// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1647: the Providers screen's API. Each endpoint, ordering that keeps the owner's comments,
//! the parser's own message for a bad add, and accounts reloaded with no restart. The stand-in
//! `mason` for the test endpoint is a shell script; nothing touches the network.

use crate::support::*;
use mason_core::access::{Principal, Role};
#[cfg(unix)]
use mason_core::State;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;

const PROVIDERS: &str = "# my accounts\n[provider.alpha]\nadapter = \"claude\"\nbilling = \"free\"\n\
    priority = 2 # second\n\n# the spare\n[provider.beta]\nadapter = \"claude\"\nbilling = \"free\"\n\
    priority = 1\n";

fn call(d: &Arc<Daemon>, method: &str, path: &str, body: Value) -> (u16, Value) {
    call_as(d, Principal::OwnerLocal, method, path, body)
}

fn call_as(d: &Arc<Daemon>, who: Principal, method: &str, path: &str, body: Value) -> (u16, Value) {
    let d = d.clone();
    let method = method.to_string();
    let path = path.to_string();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let mut req = axum::http::Request::builder()
                .method(method.as_str())
                .uri(path)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            req.extensions_mut().insert(who);
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}

fn world(providers: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("test -f hello.txt", happy_script());
    std::fs::write(s.config_dir.join("providers.toml"), providers).unwrap();
    s.write_project("scratch", "test -f hello.txt", "");
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    (s, d)
}

fn names(d: &Daemon) -> Vec<String> {
    mason_daemon::proxy::by_priority(d.accounts.get())
        .iter()
        .map(|a| a.name.clone())
        .collect()
}

fn file(s: &Scratch) -> String {
    std::fs::read_to_string(s.config_dir.join("providers.toml")).unwrap()
}

#[test]
fn the_list_is_in_the_owners_order_with_a_description() {
    let (_s, d) = world(PROVIDERS);
    let (code, v) = call(&d, "GET", "/providers", Value::Null);
    assert_eq!(code, 200, "{v}");
    let rows = v["providers"].as_array().unwrap();
    let got: Vec<&str> = rows.iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert_eq!(got, ["beta", "alpha"]);
    assert!(rows[0]["description"].as_str().unwrap().contains("tier"));
    assert!(rows[0]["test"].is_null());
    assert!(v["policy"].is_string());
}

#[test]
fn the_adapters_say_what_each_needs() {
    let (_s, d) = world(PROVIDERS);
    let (code, v) = call(&d, "GET", "/providers/adapters", Value::Null);
    assert_eq!(code, 200);
    let rows = v["adapters"].as_array().unwrap();
    let claude = rows.iter().find(|r| r["name"] == "claude").unwrap();
    assert!(!claude["install"].as_str().unwrap().is_empty());
    assert!(!claude["login"].as_str().unwrap().is_empty());
    assert!(claude["billing"]
        .as_array()
        .unwrap()
        .contains(&json!("credits")));
    assert_eq!(rows.len(), mason_daemon::adapter_registry::names().len());
}

#[test]
fn ordering_rewrites_priority_and_keeps_comments_and_applies_at_once() {
    let (s, d) = world(PROVIDERS);
    assert_eq!(names(&d), ["beta", "alpha"]);
    let (code, v) = call(
        &d,
        "POST",
        "/providers/order",
        json!({"order": ["alpha", "beta"]}),
    );
    assert_eq!(code, 200, "{v}");
    let text = file(&s);
    assert!(text.contains("# my accounts"), "{text}");
    assert!(text.contains("# the spare"), "{text}");
    assert!(text.contains("priority = 1 # second"), "{text}");
    assert_eq!(names(&d), ["alpha", "beta"]);
    // Naming too few accounts, or an unknown one, changes nothing.
    let (code, v) = call(&d, "POST", "/providers/order", json!({"order": ["alpha"]}));
    assert_eq!(code, 400);
    assert!(
        v["error"].as_str().unwrap().contains("every account"),
        "{v}"
    );
    assert_eq!(file(&s), text);
}

#[test]
fn an_invalid_add_gets_the_parsers_message_and_changes_nothing() {
    let (s, d) = world(PROVIDERS);
    let before = file(&s);
    let (code, v) = call(
        &d,
        "POST",
        "/providers",
        json!({"name": "gamma", "adapter": "claude", "billing": "credits"}),
    );
    assert_eq!(code, 400);
    assert!(
        v["error"].as_str().unwrap().contains("monthly_credit_usd"),
        "{v}"
    );
    let (code, v) = call(
        &d,
        "POST",
        "/providers",
        json!({"name": "gamma", "adapter": "nope", "billing": "free"}),
    );
    assert_eq!(code, 400);
    assert!(v["error"].as_str().unwrap().contains("adapter"), "{v}");
    let (code, _) = call(
        &d,
        "POST",
        "/providers",
        json!({"name": "alpha", "adapter": "claude", "billing": "free"}),
    );
    assert_eq!(code, 400, "a name already there");
    assert_eq!(file(&s), before);
    assert_eq!(d.accounts.len(), 2);
}

#[test]
fn an_add_is_live_without_a_restart_and_returns_the_owners_steps() {
    let (s, d) = world(PROVIDERS);
    let (code, v) = call(
        &d,
        "POST",
        "/providers",
        json!({"name": "gamma", "adapter": "codex", "billing": "free", "priority": 0}),
    );
    assert_eq!(code, 200, "{v}");
    let steps: Vec<&str> = v["instructions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert!(
        steps.iter().any(|l| l.contains("Log it in yourself")),
        "{steps:?}"
    );
    assert!(file(&s).contains("# my accounts"));
    assert_eq!(names(&d), ["gamma", "beta", "alpha"]);
    let limit = d.broker.limit(&mason_daemon::sched::llm_resource("gamma"));
    assert!(limit.is_some_and(|n| n > 0), "the new account has sessions");
    // The file is what a restart would read.
    let again = mason_daemon::providers::load(&s.config_dir).unwrap();
    assert_eq!(again.len(), 3);
}

#[test]
fn a_remove_is_refused_while_a_session_runs_and_goes_through_after() {
    let (s, d) = world(PROVIDERS);
    let uses = [("llm:alpha".to_string(), 1)].into();
    let lease = d.broker.lease_open("busy", &uses);
    wait_for("the lease", 10, || {
        matches!(
            d.broker.lease_poll(lease),
            mason_daemon::sched::LeaseState::Granted { .. }
        )
    });
    let (code, v) = call(&d, "DELETE", "/providers/alpha", Value::Null);
    assert_eq!(code, 409, "{v}");
    assert!(v["error"].as_str().unwrap().contains("running"), "{v}");
    assert_eq!(d.accounts.len(), 2);
    let (code, v) = call(&d, "DELETE", "/providers/beta", Value::Null);
    assert_eq!(code, 200, "{v}");
    assert_eq!(names(&d), ["alpha"]);
    assert!(!file(&s).contains("beta"));
    assert!(file(&s).contains("# my accounts"));
    // It is still busy; and the last account could not go in any case (no accounts is not a
    // configuration).
    let (code, _) = call(&d, "DELETE", "/providers/alpha", Value::Null);
    assert_eq!(code, 409);
    let (code, _) = call(&d, "DELETE", "/providers/nobody", Value::Null);
    assert_eq!(code, 404);
}

// The stand-in CLI is a sh script with Unix permissions; Windows has none yet, so it and the
// tests that use it are Unix-only.
#[cfg(unix)]
fn stand_in_cli(s: &Scratch, body: &str) -> std::path::PathBuf {
    let p = s.config_dir.join("fake-mason.sh");
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[cfg(unix)]
fn wait_test(d: &Arc<Daemon>, name: &str) -> Value {
    let mut last = Value::Null;
    wait_for("the test to end", 60, || {
        last = call(d, "GET", &format!("/providers/{name}/test"), Value::Null).1;
        last["state"].as_str().is_some_and(|s| s != "running")
    });
    last
}

#[cfg(unix)]
#[test]
fn a_test_runs_the_cli_in_the_background_and_keeps_its_progress_and_result() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    s.write_project("scratch", "test -f hello.txt", "");
    let cli = stand_in_cli(
        &s,
        "echo \"args: $*\"; echo \"config: $MASON_CONFIG_DIR\"; test \"$3\" = alpha",
    );
    let d = s.start_with(|c| c.cli_bin = Some(cli.clone()));
    let (code, v) = call(&d, "POST", "/providers/alpha/test", json!({}));
    assert_eq!(code, 200, "{v}");
    let done = wait_test(&d, "alpha");
    assert_eq!(done["state"], "passed", "{done}");
    let lines = done["lines"].to_string();
    assert!(lines.contains("provider test alpha"), "{lines}");
    // The list carries the result too.
    let (_, list) = call(&d, "GET", "/providers", Value::Null);
    let row = list["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "alpha")
        .unwrap();
    assert_eq!(row["test"]["state"], "passed");
    // A failing command is a failed test, with its exit code.
    let (code, _) = call(&d, "POST", "/providers/beta/test", json!({}));
    assert_eq!(code, 200);
    let done = wait_test(&d, "beta");
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["exit"], 1);
    let (code, _) = call(&d, "POST", "/providers/nobody/test", json!({}));
    assert_eq!(code, 404);
}

#[test]
fn a_hand_edit_is_picked_up_by_a_reload() {
    let (s, d) = world(PROVIDERS);
    std::fs::write(
        s.config_dir.join("providers.toml"),
        format!("{PROVIDERS}\n[provider.delta]\nadapter = \"claude\"\nbilling = \"free\"\n"),
    )
    .unwrap();
    assert_eq!(d.accounts.len(), 2);
    assert_eq!(mason_daemon::provider_api::reload(&d).unwrap(), 3);
    assert_eq!(d.accounts.len(), 3);
}

const DEVICE: Principal = Principal::Device {
    id: 1,
    role: Role::Owner,
};

fn refused(code: u16, v: &Value, key: &str) {
    assert_eq!(code, 403, "{v}");
    let why = v["error"].as_str().unwrap();
    assert!(why.contains(&format!("`{key}`")), "{why}");
    assert!(why.contains("on the Mac running masond"), "{why}");
}

/// A claude account with a key of its own, as the two SR-16 tests add it.
fn account_with(key: &str, value: &str) -> Value {
    let mut v = json!({"name": "gamma", "adapter": "claude", "billing": "free"});
    v[key] = json!(value);
    v
}

#[test]
fn a_device_cannot_add_an_account_with_an_endpoint_or_an_env_file() {
    let (s, d) = world(PROVIDERS);
    std::fs::write(s.config_dir.join("g.env"), "").unwrap();
    let before = file(&s);
    for (key, value) in [
        ("endpoint", "http://127.0.0.1:9"),
        ("env_file", "g.env"),
        ("bin", "x"),
    ] {
        let body = account_with(key, value);
        let (code, v) = call_as(&d, DEVICE, "POST", "/providers", body);
        refused(code, &v, key);
    }
    assert_eq!(file(&s), before);
    assert_eq!(d.accounts.len(), 2);
    // Without those keys a device adds an account as before.
    let body = json!({"name": "gamma", "adapter": "claude", "billing": "free"});
    let (code, v) = call_as(&d, DEVICE, "POST", "/providers", body);
    assert_eq!(code, 200, "{v}");
}

#[test]
fn a_device_cannot_choose_the_program_of_a_test() {
    let (_s, d) = world(PROVIDERS);
    for (key, value) in [
        ("bin", "x"),
        ("endpoint", "http://127.0.0.1:9"),
        ("env_file", "g.env"),
    ] {
        let mut body = json!({});
        body[key] = json!(value);
        let (code, v) = call_as(&d, DEVICE, "POST", "/providers/alpha/test", body);
        refused(code, &v, key);
    }
    let (_, v) = call(&d, "GET", "/providers/alpha/test", Value::Null);
    assert!(v.is_null(), "no test was started: {v}");
}

#[cfg(unix)]
#[test]
fn the_owner_on_this_mac_still_can() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    std::fs::write(s.config_dir.join("g.env"), "").unwrap();
    s.write_project("scratch", "test -f hello.txt", "");
    let cli = stand_in_cli(&s, "echo ok");
    let d = s.start_with(|c| c.cli_bin = Some(cli.clone()));
    let mut body = account_with("endpoint", "http://127.0.0.1:9");
    body["env_file"] = json!("g.env");
    body["co_author"] = json!("Qwen3-Coder <noreply@qwen.ai>");
    let (code, v) = call(&d, "POST", "/providers", body);
    assert_eq!(code, 200, "{v}");
    let (code, v) = call(&d, "POST", "/providers/gamma/test", json!({"bin": "x"}));
    assert_eq!(code, 200, "{v}");
    let done = wait_test(&d, "gamma");
    assert_eq!(done["state"], "passed", "{done}");
    assert!(done["lines"].to_string().contains("--bin x"), "{done}");
}

/// The exit test's flow in one process: add an account, put it first, test it, and a task lands
/// on it, with the same daemon throughout.
#[cfg(unix)]
#[test]
fn a_task_lands_on_an_account_added_while_the_daemon_runs() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.base]\nadapter = \"claude\"\nbilling = \"free\"\n",
    )
    .unwrap();
    s.write_project("scratch", "test -f hello.txt", "");
    let cli = stand_in_cli(&s, "echo ok");
    let d = s.start_with(|c| c.cli_bin = Some(cli.clone()));
    let (code, v) = call(
        &d,
        "POST",
        "/providers",
        json!({"name": "fake", "adapter": "claude", "billing": "free"}),
    );
    assert_eq!(code, 200, "{v}");
    let (code, v) = call(
        &d,
        "POST",
        "/providers/order",
        json!({"order": ["fake", "base"]}),
    );
    assert_eq!(code, 200, "{v}");
    call(&d, "POST", "/providers/fake/test", json!({}));
    assert_eq!(wait_test(&d, "fake")["state"], "passed");
    let t = file_task(&d, "Add a hello file");
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(d.chosen_account(t).as_deref(), Some("fake"));
}

fn statuses(d: &Arc<Daemon>) -> Vec<mason_protocol::ProviderStatus> {
    let w = d.world().unwrap();
    mason_daemon::views::Ctx::new(d, &w).usage().providers
}

fn status_of(d: &Arc<Daemon>, name: &str) -> mason_protocol::ProviderStatus {
    statuses(d).into_iter().find(|p| p.name == name).unwrap()
}

/// Task 4594: a window that will run out before its reset reads as pacing, not plain accepting.
#[test]
fn the_status_of_a_paced_account_says_why() {
    use mason_adapter_api::{UsageSnapshot, Window, WindowState};
    let (_s, d) = world(PROVIDERS);
    let t = mason_daemon::daemon::now_ms() / 1000;
    for (u, at) in [(0.02, t - 720), (0.22, t - 300), (0.47, t - 5)] {
        let snap = UsageSnapshot {
            windows: vec![Window {
                id: "five_hour".into(),
                label: "5-hour".into(),
                length_secs: Some(18000),
                utilization: Some(u),
                resets_at: Some(t + 4 * 3600),
                state: WindowState::Warning,
            }],
            observed_at: Some(at),
            ..Default::default()
        };
        mason_daemon::usage::record_snapshot(&d, "alpha", &snap);
    }
    let a = status_of(&d, "alpha");
    assert_eq!(a.availability, "accepting");
    assert!(a.paced, "{}", a.pacing_text);
    assert!(
        a.pacing_text
            .starts_with("Pacing: usage window will not last"),
        "{}",
        a.pacing_text
    );
    assert_eq!(a.level, "waiting");
    assert!(a.level_text.starts_with("Pacing: "), "{}", a.level_text);
    let other = status_of(&d, "beta");
    assert!(!other.paced && other.pacing_text.is_empty());

    // The only other account is out: pacing is set aside, and the sentence says so.
    mason_daemon::holds::hold(&d, "beta", "test", None, "at its limit").unwrap();
    let a = status_of(&d, "alpha");
    assert!(!a.paced, "{}", a.pacing_text);
    assert!(
        a.pacing_text
            .contains("used because the other accounts are out"),
        "{}",
        a.pacing_text
    );
}

/// Task 4594: the sentence on the sessions moved off an account that is out.
#[test]
fn moved_sessions_are_counted_while_the_account_is_out() {
    let (_s, d) = world(PROVIDERS);
    let hold = |until_ms: Option<u64>, since_ms: u64| mason_store::AccountHold {
        account: "alpha".into(),
        kind: "limit".into(),
        why: "usage limit".into(),
        since_ms,
        until_ms,
        backoff_ms: 0,
        probe_ms: u64::MAX / 2,
        by: "test".into(),
    };
    let now = mason_daemon::daemon::now_ms();
    // Not held: a move is not counted.
    mason_daemon::moves::record_moved(&d, "alpha", "beta");
    d.store
        .put_account_hold(hold(Some(now + 3_600_000), now))
        .unwrap();
    assert_eq!(status_of(&d, "alpha").moved_text, "");
    mason_daemon::moves::record_moved(&d, "alpha", "beta");
    mason_daemon::moves::record_moved(&d, "alpha", "beta");
    let a = status_of(&d, "alpha");
    assert!(
        a.moved_text.starts_with("alpha is out until ")
            && a.moved_text.ends_with("; 2 sessions moved to beta"),
        "{}",
        a.moved_text
    );
    assert!(a.level_text.contains(&a.moved_text), "{}", a.level_text);
    assert_eq!(status_of(&d, "beta").moved_text, "");

    // A new hold, with no reset time, counts afresh.
    d.store.put_account_hold(hold(None, now + 1)).unwrap();
    assert_eq!(status_of(&d, "alpha").moved_text, "");
    mason_daemon::moves::record_moved(&d, "alpha", "beta");
    assert_eq!(
        status_of(&d, "alpha").moved_text,
        "alpha is out, reset time unknown; 1 session moved to beta"
    );

    d.store.clear_account_hold("alpha").unwrap();
    assert_eq!(status_of(&d, "alpha").moved_text, "");
}
