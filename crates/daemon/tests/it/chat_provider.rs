// SPDX-License-Identifier: GPL-3.0-or-later

//! The owner chat's provider, model and access per session, and its history (task 1621): two
//! fake accounts, the scripted agent recording each prompt, and turns that wait on files the test
//! creates, never on a time.

use crate::support;
use mason_daemon::usersession as us;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use support::*;

const PROVIDERS: &str = "[provider.alpha]\nadapter = \"claude\"\nbilling = \"free\"\n\
    [provider.beta]\nadapter = \"claude\"\nbilling = \"free\"\nmodel = \"sonnet\"\n\
    [provider.gamma]\nadapter = \"opencode\"\nbilling = \"free\"\nco_author = \"Qwen3-Coder <noreply@qwen.ai>\"\n";

fn recorder(dir: &Path, say: &str) -> Value {
    json!([
        {"sh": format!(
            "n=$(ls {d} | wc -l | tr -d ' '); printf '%s' \"$FAKE_PROMPT\" > {d}/p$n",
            d = dir.display())},
        {"say": say}
    ])
}

/// A world with a task, an open session about it on `alpha`, and `turns` scripted replies; each
/// turn's prompt lands in the returned directory as `p0`, `p1`, ...
fn world(
    turns: Vec<Value>,
) -> (
    Scratch,
    Arc<Daemon>,
    u64,
    tempfile::TempDir,
    mason_core::TaskId,
) {
    let prompts = tempfile::Builder::new()
        .prefix("prompts")
        .tempdir_in("/tmp")
        .unwrap();
    let s = Scratch::new("true", json!({"steps": {"chat": turns}}));
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    s.write_project("scratch", "true", "account = \"alpha\"");
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    let t = file_task_as(
        &d,
        "Quiet",
        "Body.",
        false,
        mason_core::TrustSource::Owner,
        true,
    );
    let pid = d.project_id_by_name("scratch").unwrap();
    let wt = d.project(pid).unwrap().worktree(&d.cfg, t.0);
    std::fs::create_dir_all(&wt).unwrap();
    let id = match us::open_for_task(&d, t, "brian", true) {
        Ok(o) => o.session.id,
        Err(_) => panic!("the session did not open"),
    };
    (s, d, id, prompts, t)
}

fn wait_idle(d: &Arc<Daemon>, id: u64, turns: u32) {
    wait_for("the reply to finish", 60, || {
        d.store
            .owner_session(id)
            .unwrap()
            .is_some_and(|s| s.state == "open" && s.turns >= turns)
    });
}

fn argv(s: &Scratch) -> Vec<String> {
    std::fs::read_to_string(format!("{}.argv", s.script.display()))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn prompt(dir: &Path, n: usize) -> String {
    std::fs::read_to_string(dir.join(format!("p{n}"))).unwrap_or_default()
}

fn set(account: &str) -> us::Settings {
    us::Settings {
        account: Some(account.into()),
        ..Default::default()
    }
}

fn say(d: &Arc<Daemon>, id: u64, text: &str, turns: u32) {
    us::post(d, id, text, "brian").unwrap();
    wait_idle(d, id, turns);
}

#[test]
fn a_chat_about_a_moved_task_starts_from_the_tasks_session() {
    let s = Scratch::new("true", json!({"steps": {"chat": [[{"say": "seen"}]]}}));
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    s.write_project("scratch", "true", "account = \"alpha\"");
    // The task was moved to `beta`; the world is new, so the task filed below is its first.
    let moved = s.data_dir.join("task-accounts");
    std::fs::create_dir_all(&moved).unwrap();
    std::fs::write(moved.join("0"), "beta").unwrap();
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    let t = file_task_as(
        &d,
        "Moved",
        "Body.",
        false,
        mason_core::TrustSource::Owner,
        true,
    );
    let pid = d.project_id_by_name("scratch").unwrap();
    std::fs::create_dir_all(d.project(pid).unwrap().worktree(&d.cfg, t.0)).unwrap();
    finished_host(
        &d,
        t,
        1,
        "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"the-tasks-own\"}\n",
    );
    let Ok(o) = us::open_for_task(&d, t, "brian", true) else {
        panic!("the session did not open");
    };
    assert_eq!(o.session.account, "beta");
    say(&d, o.session.id, "what happened?", 1);
    let a = argv(&s);
    assert!(a[0].contains("--resume the-tasks-own"), "{a:?}");
}

#[test]
fn settings_are_refused_while_the_agent_replies_and_for_what_does_not_exist() {
    let g = tempfile::Builder::new()
        .prefix("gate")
        .tempdir_in("/tmp")
        .unwrap();
    let gate: PathBuf = g.path().join("open");
    let (_s, d, id, _p, _t) = world(vec![json!([
        {"sh": crate::support::gate_loop(&gate, "0.05")},
        {"say": "done"}
    ])]);
    us::post(&d, id, "go", "brian").unwrap();
    let e = us::settings(&d, id, &set("beta"), "brian").unwrap_err();
    assert!(e.contains("still replying"), "{e}");
    std::fs::write(&gate, "").unwrap();
    wait_idle(&d, id, 1);
    let e = us::settings(&d, id, &set("nowhere"), "brian").unwrap_err();
    assert!(
        e.contains("no account nowhere") && e.contains("alpha"),
        "{e}"
    );
    let e = us::settings(
        &d,
        id,
        &us::Settings {
            effort: Some("sideways".into()),
            ..Default::default()
        },
        "brian",
    )
    .unwrap_err();
    assert!(e.contains("effort levels"), "{e}");
    let e = us::settings(
        &d,
        id,
        &us::Settings {
            access: Some("root".into()),
            ..Default::default()
        },
        "brian",
    )
    .unwrap_err();
    assert!(e.contains("read_only or write"), "{e}");
    us::end(&d, id, "brian").unwrap();
    let e = us::settings(&d, id, &set("beta"), "brian").unwrap_err();
    assert!(e.contains("reopen"), "{e}");
}

#[test]
fn switching_account_replays_the_transcript_once_and_the_next_turn_resumes() {
    let p = tempfile::Builder::new()
        .prefix("prompts")
        .tempdir_in("/tmp")
        .unwrap();
    let turns = vec![
        recorder(p.path(), "alpha says: look at the parser"),
        recorder(p.path(), "beta says: agreed"),
        recorder(p.path(), "beta again"),
        recorder(p.path(), "alpha is back"),
    ];
    let (s, d, id, _unused, _t) = world(turns);
    say(&d, id, "first question", 1);
    let st = us::settings(&d, id, &set("beta"), "brian").unwrap();
    // The model is an account's own: it went back to the account's default.
    assert_eq!((st.account.as_str(), st.model.as_str()), ("beta", ""));
    say(&d, id, "second question", 2);
    // The second account's first prompt carries the earlier conversation, then the new message.
    let p1 = prompt(p.path(), 1);
    assert!(p1.contains("# The conversation so far"), "{p1}");
    assert!(p1.contains("Owner: first question"), "{p1}");
    assert!(p1.contains("Agent: alpha says: look at the parser"), "{p1}");
    assert!(p1.contains("task #"), "the draft leads: {p1}");
    assert!(p1.ends_with("# The owner writes\nsecond question"), "{p1}");
    // The account's own default model went to the CLI.
    let a = argv(&s);
    assert_eq!(a.len(), 2, "{a:?}");
    assert!(!a[1].contains("--resume"), "{a:?}");
    assert!(a[1].contains("--model sonnet"), "{a:?}");
    // The next turn on the same account resumes, and replays nothing.
    say(&d, id, "third question", 3);
    let a = argv(&s);
    assert!(a[2].contains("--resume fake-claude-session"), "{a:?}");
    let p2 = prompt(p.path(), 2);
    assert_eq!(p2, "third question");
    // Back on the first account: it resumes its own session and is told what it missed.
    us::settings(&d, id, &set("alpha"), "brian").unwrap();
    say(&d, id, "fourth question", 4);
    let a = argv(&s);
    assert!(a[3].contains("--resume fake-claude-session"), "{a:?}");
    let p3 = prompt(p.path(), 3);
    assert!(p3.contains("# What was said while you were away"), "{p3}");
    assert!(
        p3.contains("Owner: second question") && p3.contains("Agent: beta again"),
        "{p3}"
    );
    assert!(!p3.contains("first question"), "{p3}");
    assert!(p3.ends_with("# The owner writes\nfourth question"), "{p3}");
    // Each turn's status row names its account and provider.
    let m = d.store.owner_messages(id, 0).unwrap();
    let who: Vec<String> = m
        .iter()
        .filter(|m| m.kind == "status")
        .map(|m| {
            let v: Value = serde_json::from_str(&m.meta).unwrap();
            format!("{}/{}", v["account"], v["provider"])
        })
        .collect();
    assert_eq!(
        who,
        [
            "\"alpha\"/\"claude\"",
            "\"beta\"/\"claude\"",
            "\"beta\"/\"claude\"",
            "\"alpha\"/\"claude\""
        ]
    );
    // A switch is a row of its own in the transcript.
    assert!(m
        .iter()
        .any(|m| m.kind == "notice" && m.meta.contains("settings") && m.text.contains("beta")));
}

#[test]
fn access_reaches_the_argv_and_write_is_an_intervention() {
    let p = tempfile::tempdir().unwrap();
    let (s, d, id, _u, t) = world(vec![
        recorder(p.path(), "one"),
        recorder(p.path(), "two"),
        recorder(p.path(), "three"),
    ]);
    say(&d, id, "look", 1);
    let st = us::settings(
        &d,
        id,
        &us::Settings {
            access: Some("write".into()),
            ..Default::default()
        },
        "brian",
    )
    .unwrap();
    assert_eq!(st.access, "write");
    assert!(d
        .store
        .interventions(0)
        .unwrap()
        .iter()
        .any(|i| i.kind == "session_write" && i.who == "brian"));
    // Same provider, a new model: the adapter resumes with it.
    us::settings(
        &d,
        id,
        &us::Settings {
            model: Some("haiku".into()),
            effort: Some("high".into()),
            ..Default::default()
        },
        "brian",
    )
    .unwrap();
    say(&d, id, "edit", 2);
    us::settings(
        &d,
        id,
        &us::Settings {
            access: Some("read_only".into()),
            ..Default::default()
        },
        "brian",
    )
    .unwrap();
    say(&d, id, "again", 3);
    let a = argv(&s);
    assert!(a[0].contains("--permission-mode plan"), "{a:?}");
    assert!(a[1].contains("--permission-mode dontAsk"), "{a:?}");
    assert!(
        a[1].contains("--model haiku") && a[1].contains("--effort high"),
        "{a:?}"
    );
    assert!(a[1].contains("--resume fake-claude-session"), "{a:?}");
    assert!(a[2].contains("--permission-mode plan"), "{a:?}");
    // A session opened with settings starts with them.
    us::end(&d, id, "brian").unwrap();
    let o = match us::open_for_task_with(
        &d,
        t,
        "brian",
        true,
        &us::Settings {
            account: Some("beta".into()),
            access: Some("write".into()),
            ..Default::default()
        },
    ) {
        Ok(o) => o,
        Err(_) => panic!("did not open"),
    };
    assert!(o.created);
    assert_eq!(
        (o.session.account.as_str(), o.session.access.as_str()),
        ("beta", "write")
    );
}

#[test]
fn an_adapter_without_a_read_only_mode_is_refused_not_pretended() {
    let (_s, d, id, _p, _t) = world(vec![]);
    let c = us::choices(&d);
    let acct = |n: &str| -> Value {
        c["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["account"] == n)
            .unwrap()
            .clone()
    };
    assert_eq!(c["accounts"].as_array().unwrap().len(), 3);
    assert_eq!(acct("alpha")["provider"], "claude");
    assert_eq!(acct("alpha")["read_only"], true);
    assert_eq!(acct("alpha")["models"], json!(["opus", "sonnet", "haiku"]));
    assert_eq!(acct("beta")["models"][0], "sonnet");
    assert_eq!(acct("gamma")["provider"], "opencode");
    assert_eq!(acct("gamma")["read_only"], false);
    assert!(!acct("alpha")["effort_levels"]
        .as_array()
        .unwrap()
        .is_empty());
    // The default access is read-only, which gamma cannot do: switching says so.
    let e = us::settings(&d, id, &set("gamma"), "brian").unwrap_err();
    assert!(e.contains("no read-only mode"), "{e}");
    let ok = us::settings(
        &d,
        id,
        &us::Settings {
            account: Some("gamma".into()),
            access: Some("write".into()),
            ..Default::default()
        },
        "brian",
    )
    .unwrap();
    assert_eq!(ok.account, "gamma");
    // And back on read-only, a message is refused the same way.
    d.store
        .set_owner_session_settings(id, "gamma", "", "", "read_only", "", 0)
        .unwrap();
    let e = us::post(&d, id, "hello", "brian").unwrap_err();
    assert!(e.contains("no read-only mode"), "{e}");
}

#[test]
fn an_ended_task_session_is_listed_with_all_and_reopens() {
    let p = tempfile::tempdir().unwrap();
    let (s, d, id, _u, t) = world(vec![recorder(p.path(), "one"), recorder(p.path(), "two")]);
    say(&d, id, "hello", 1);
    us::end(&d, id, "brian").unwrap();
    assert!(us::list(&d, false, None).unwrap().is_empty());
    let all = us::list(&d, true, Some(t.0)).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].state, "ended");
    assert!(us::list(&d, true, Some(t.0 + 99)).unwrap().is_empty());
    assert!(us::post(&d, id, "late", "brian").is_err());
    let r = us::reopen(&d, id, "brian").unwrap();
    assert_eq!(r.state, "open");
    assert_eq!(r.ended_ms, 0);
    // Not ended any more, so not reopened twice.
    assert!(us::reopen(&d, id, "brian")
        .unwrap_err()
        .contains("not ended"));
    // The adapter session is resumed.
    say(&d, id, "back", 2);
    let a = argv(&s);
    assert!(a[1].contains("--resume fake-claude-session"), "{a:?}");
    assert!(d
        .store
        .interventions(0)
        .unwrap()
        .iter()
        .any(|i| i.kind == "reopen_session"));
    // Another session of the task is open: an older one does not reopen beside it.
    us::end(&d, id, "brian").unwrap();
    let o = match us::open_for_task(&d, t, "brian", true) {
        Ok(o) => o,
        Err(_) => panic!("did not open"),
    };
    let e = us::reopen(&d, id, "brian").unwrap_err();
    assert!(
        e.contains(&format!("session #{} open", o.session.id)),
        "{e}"
    );
}

#[test]
fn an_ended_health_session_reopens_read_only() {
    let (_s, d, _id, _p, _t) = world(vec![]);
    let sid = d
        .store
        .add_owner_session(None, "health", "alpha", "health", 1)
        .unwrap();
    d.store
        .set_owner_session_settings(sid, "alpha", "", "", "write", "old-session", 3)
        .unwrap();
    d.store.set_owner_session_state(sid, "ended", 2).unwrap();
    let r = us::reopen(&d, sid, "brian").unwrap();
    assert_eq!((r.state.as_str(), r.access.as_str()), ("open", "read_only"));
    assert_eq!(r.adapter_session, "old-session");
    let m = d.store.owner_messages(sid, 0).unwrap();
    assert!(m.iter().any(|m| m.text.contains("read-only")), "{m:?}");
    // It cannot be made writable.
    let e = us::settings(
        &d,
        sid,
        &us::Settings {
            access: Some("write".into()),
            ..Default::default()
        },
        "brian",
    )
    .unwrap_err();
    assert!(e.contains("read-only"), "{e}");
}
