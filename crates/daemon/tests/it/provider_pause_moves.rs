// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2579: a step never waits on a paused provider while another accepts, and every wait at
//! an account's gate is a provider wait shown on its card. Two fake-claude accounts. The explore
//! step runs on `a` and holds at a gate file until the test has paused `a`, so the develop step
//! starts with `a` paused. No network; the only waiting is polling for state.

use crate::support::*;
use mason_core::*;
use mason_daemon::daemon::Daemon;
use mason_daemon::{holds, moves};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

fn providers(b_billing: &str) -> String {
    format!(
        "[provider.a]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 1\npriority = 1\n\
         [provider.b]\nadapter = \"claude\"\nbilling = \"{b_billing}\"\nsessions = 1\npriority = 2\n"
    )
}

fn gated_explore(gate: &Path) -> Value {
    json!([
        {"sh": crate::support::gate_loop(gate, "0.2")},
        {"call": {"tool": "submit_plan", "args": {
            "summary": "add hello.txt", "files": ["hello.txt"], "approach": "write the file",
            "acceptance_criteria": ["hello.txt exists"]}}}
    ])
}

fn limit_turn() -> Value {
    json!([
        {"rate_limit": {"status": "rejected", "window": "five_hour", "resets_in": 3600,
            "windows": {"five_hour": {"utilization": 1.0, "status": "rejected"}}}},
        {"result": {"is_error": true, "text": "You've hit your limit", "api_error_status": 429}}
    ])
}

fn start_with(
    explore: Value,
    develop: Vec<Value>,
    cfg: impl FnOnce(&mut mason_daemon::config::DaemonConfig),
) -> (Scratch, Arc<Daemon>) {
    let script = json!({"steps": {"explore": [explore], "develop": develop}});
    let s = Scratch::new("test -f hello.txt", script);
    std::fs::write(
        s.config_dir.join("providers.toml"),
        providers("subscription"),
    )
    .unwrap();
    s.write_project("scratch", "test -f hello.txt", "");
    let d = s.start_with(cfg);
    (s, d)
}

fn gated(b_billing: &str) -> (Scratch, Arc<Daemon>, tempfile::TempDir) {
    let gate = tempfile::Builder::new()
        .prefix("pm")
        .tempdir_in("/tmp")
        .unwrap();
    let script = json!({"steps": {
        "explore": [gated_explore(&gate.path().join("go"))],
        "develop": [develop_turn()]}});
    let s = Scratch::new("test -f hello.txt", script);
    std::fs::write(s.config_dir.join("providers.toml"), providers(b_billing)).unwrap();
    s.write_project("scratch", "test -f hello.txt", "");
    let d = s.start();
    (s, d, gate)
}

fn release(gate: &tempfile::TempDir) {
    std::fs::write(gate.path().join("go"), "").unwrap();
}

/// The task is explored on `a`; pause `a`, then let the explore step end.
fn paused_on_a(d: &Arc<Daemon>, gate: &tempfile::TempDir) -> TaskId {
    let t = file_task(d, "paused account");
    wait_for("the explore step on a", 90, || {
        d.chosen_account(t).as_deref() == Some("a")
    });
    holds::pause(d, "a", "brian", None, "").unwrap();
    release(gate);
    t
}

fn card_rows(d: &Arc<Daemon>, account: &str) -> Vec<(u64, bool)> {
    let w = d.world().unwrap();
    let v = mason_daemon::views::Ctx::new(d, &w).usage();
    v.providers
        .iter()
        .find(|p| p.name == account)
        .map(|p| p.serving.iter().map(|r| (r.task, r.waiting)).collect())
        .unwrap_or_default()
}

fn said(d: &Arc<Daemon>, t: TaskId, what: &str) -> bool {
    d.progress_of_task(t)
        .iter()
        .any(|p| p.message.contains(what))
}

#[test]
fn a_step_whose_account_is_paused_starts_on_the_one_that_accepts() {
    let (_s, d, gate) = gated("subscription");
    let t = paused_on_a(&d, &gate);
    wait_for("the step to move", 90, || {
        d.chosen_account(t).as_deref() == Some("b")
    });
    assert!(
        said(&d, t, "moved from a (paused by brian"),
        "no activity line"
    );
    wait_state(&d, t, State::Landed, 90);
    assert!(d.provider_waits.get(t.0).is_none());
    assert!(card_rows(&d, "a").is_empty());
}

#[test]
fn with_both_paused_the_step_waits_and_shows_on_the_card_until_resumed() {
    let (_s, d, gate) = gated("subscription");
    holds::pause(&d, "b", "brian", None, "").unwrap();
    let t = paused_on_a(&d, &gate);
    wait_for("a provider wait", 90, || {
        d.provider_waits.get(t.0).is_some()
    });
    let w = d.provider_waits.get(t.0).unwrap();
    assert_eq!(w.account, "a");
    assert!(w.reason.starts_with("paused by brian"), "{}", w.reason);
    assert!(moves::line(&d, t.0).is_some());
    assert!(card_rows(&d, "a").contains(&(t.0, true)));
    assert_eq!(d.chosen_account(t).as_deref(), Some("a"));
    holds::release(&d, "a", "brian").unwrap();
    wait_state(&d, t, State::Landed, 90);
    assert!(d.provider_waits.get(t.0).is_none());
    assert!(card_rows(&d, "a").is_empty());
}

#[test]
fn a_step_already_waiting_at_a_limit_moves_when_its_account_is_paused() {
    // A set `move_after`: the limit waits, and only the pause moves it at once.
    let (_s, d) = start_with(explore_turn(), vec![limit_turn(), develop_turn()], |c| {
        c.move_after_ms = Some(3_600_000)
    });
    let t = file_task(&d, "limited");
    wait_for("the limit wait", 90, || d.provider_waits.get(t.0).is_some());
    let w = d.provider_waits.get(t.0).unwrap();
    assert_eq!(
        (w.account.as_str(), w.reason.as_str()),
        ("a", "usage limit")
    );
    // A usage limit waits out `move_after`: nothing asked for a move.
    assert!(d.provider_waits.moving(t.0).is_none());
    assert_eq!(d.chosen_account(t).as_deref(), Some("a"));
    holds::pause(&d, "a", "brian", None, "").unwrap();
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(d.chosen_account(t).as_deref(), Some("b"));
    assert!(d.provider_waits.get(t.0).is_none());
}

#[test]
fn under_fiscal_restraint_a_pause_does_not_move_a_step_onto_a_billed_account() {
    let (_s, d, gate) = gated("api");
    let t = paused_on_a(&d, &gate);
    wait_for("a provider wait", 90, || {
        d.provider_waits.get(t.0).is_some()
    });
    assert_eq!(d.chosen_account(t).as_deref(), Some("a"));
    assert!(d.provider_waits.moving(t.0).is_none());
    assert_eq!(moves::offered(&d, t.0), None);
    assert!(card_rows(&d, "a").contains(&(t.0, true)));
    holds::release(&d, "a", "brian").unwrap();
    wait_state(&d, t, State::Landed, 90);
    assert!(card_rows(&d, "a").is_empty());
}
