// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1645: a session waiting at a provider limit shows the wait, and can be moved to another
//! account. Two fake-claude accounts; the first turn hits a limit whose reset is an hour away, the
//! next turn (on the other account) records the prompt it was started with. No network, nothing
//! timed: a set `move_after` is asked at an injected clock, and without one (decision 4334) the
//! tests poll for where the sessions went. The tests of the owner's move set a long `move_after`
//! so that nothing moves by itself.

use crate::support::*;
use mason_core::*;
use mason_daemon::moves;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

const PROVIDERS: &str =
    "[provider.a]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 1\npriority = 1\n\
     [provider.b]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 1\npriority = 2\n";

const HOUR: u64 = 3_600_000;

fn limit_turn() -> Value {
    json!([
        {"say": "working on the first half"},
        {"sh": "echo partial > partial.txt && git add partial.txt"},
        {"rate_limit": {"status": "rejected", "window": "five_hour", "resets_in": 3600,
            "windows": {"five_hour": {"utilization": 1.0, "status": "rejected"}}}},
        {"result": {"is_error": true, "text": "You've hit your limit", "api_error_status": 429}}
    ])
}

fn recording_turn(prompts: &Path) -> Value {
    json!([
        {"sh": format!("printf '%s' \"$FAKE_PROMPT\" > {}", prompts.join("moved").display())},
        {"sh": TASK_SCRIPT_COMMIT},
        {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}
    ])
}

fn world(
    cfg: impl FnOnce(&mut mason_daemon::config::DaemonConfig),
) -> (
    Scratch,
    Arc<mason_daemon::daemon::Daemon>,
    tempfile::TempDir,
) {
    let prompts = tempfile::Builder::new()
        .prefix("mv")
        .tempdir_in("/tmp")
        .unwrap();
    let script = json!({"steps": {
        "explore": [explore_turn()],
        "develop": [limit_turn(), recording_turn(prompts.path())]}});
    let s = Scratch::new("test -f hello.txt", script);
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    s.write_project("scratch", "test -f hello.txt", "");
    let d = s.start_with(cfg);
    (s, d, prompts)
}

fn waits_at_limit(d: &Arc<mason_daemon::daemon::Daemon>, t: TaskId) {
    wait_for("the session to wait at the limit", 90, || {
        d.provider_waits.get(t.0).is_some()
    });
}

#[test]
fn a_limit_is_a_wait_with_the_reset_and_a_move_restarts_it_on_the_other_account() {
    let (_s, d, prompts) = world(|c| c.move_after_ms = Some(HOUR));
    let t = file_task(&d, "limited");
    waits_at_limit(&d, t);
    let w = d.provider_waits.get(t.0).unwrap();
    assert_eq!(w.account, "a");
    assert!(w
        .until_ms
        .is_some_and(|u| u > mason_daemon::daemon::now_ms()));
    let line = moves::line(&d, t.0).unwrap();
    assert!(
        line.starts_with("waiting for a limit, expected about "),
        "{line}"
    );
    assert_eq!(moves::offered(&d, t.0).as_deref(), Some("b"));
    assert_eq!(moves::request(&d, t.0, None, false).as_deref(), Ok("b"));
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(d.chosen_account(t).as_deref(), Some("b"));
    assert!(d.provider_waits.get(t.0).is_none());
    let hold = mason_daemon::holds::hold_of(&d, "a").expect("a is still held");
    assert_eq!(
        moves::moved_off(&d, "a", hold.since_ms),
        [("b".to_string(), 1)]
    );
    let note = std::fs::read_to_string(prompts.path().join("moved")).unwrap();
    assert!(
        note.contains("moved from account a to b")
            && note.contains("Task #")
            && note.contains("partial.txt")
            && note.contains("working on the first half"),
        "{note}"
    );
}

#[test]
fn a_move_is_refused_while_no_other_account_accepts() {
    let (_s, d, _p) = world(|c| c.move_after_ms = Some(HOUR));
    mason_daemon::holds::hold(&d, "b", "test", None, "at its limit").unwrap();
    let t = file_task(&d, "limited");
    waits_at_limit(&d, t);
    assert_eq!(moves::offered(&d, t.0), None);
    let e = moves::request(&d, t.0, None, false).unwrap_err();
    assert!(
        e.contains("no other account") && e.contains("b: held"),
        "{e}"
    );
    assert!(moves::request(&d, t.0, Some("a"), false).is_err());
    assert!(moves::request(&d, 9999, None, false).is_err());
    mason_daemon::holds::release(&d, "b", "test").unwrap();
    assert_eq!(
        moves::request(&d, t.0, Some("b"), false).as_deref(),
        Ok("b")
    );
    wait_state(&d, t, State::Landed, 90);
}

#[test]
fn under_move_after_the_move_happens_by_itself_at_the_configured_wait() {
    let hour = HOUR;
    let (_s, d, _p) = world(|c| c.move_after_ms = Some(hour));
    let t = file_task(&d, "limited");
    waits_at_limit(&d, t);
    let since = d.provider_waits.get(t.0).unwrap().since_ms;
    assert!(!moves::auto(&d, t.0, since + hour - 1));
    assert!(d.provider_waits.moving(t.0).is_none());
    assert!(moves::auto(&d, t.0, since + hour));
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(d.chosen_account(t).as_deref(), Some("b"));
}

#[test]
fn with_no_move_after_a_limit_moves_the_session_without_a_request_in_each_routing_mode() {
    use mason_daemon::proxy::Routing;
    for mode in [
        Routing::PreferredAlways,
        Routing::PreferredNormally,
        Routing::Preferred,
        Routing::Balanced,
    ] {
        let (_s, d, prompts) = world(|c| c.llm_routing = mode);
        let t = file_task(&d, "limited");
        wait_state(&d, t, State::Landed, 90);
        let note = std::fs::read_to_string(prompts.path().join("moved")).unwrap();
        assert!(note.contains("moved from account a to b"), "{note}");
        assert_eq!(d.chosen_account(t).as_deref(), Some("b"), "{}", mode.name());
    }
}

/// A usage limit on `account` for an hour, as a session's refusal would leave it.
fn limit(d: &Arc<mason_daemon::daemon::Daemon>, account: &str) {
    let now = mason_daemon::daemon::now_ms();
    d.store
        .put_account_hold(mason_store::AccountHold {
            account: account.into(),
            kind: "limit".into(),
            why: "usage limit".into(),
            since_ms: now,
            until_ms: Some(now + HOUR),
            backoff_ms: 0,
            probe_ms: 0,
            by: "test".into(),
        })
        .unwrap();
}

#[test]
fn a_step_starting_on_a_held_account_moves_too() {
    let gate = tempfile::Builder::new()
        .prefix("mv")
        .tempdir_in("/tmp")
        .unwrap();
    let explore = json!([
        {"sh": gate_loop(&gate.path().join("go"), "0.2")},
        {"call": {"tool": "submit_plan", "args": {
            "summary": "add hello.txt", "files": ["hello.txt"], "approach": "write the file",
            "acceptance_criteria": ["hello.txt exists"]}}}
    ]);
    let script = json!({"steps": {"explore": [explore], "develop": [develop_turn()]}});
    let s = Scratch::new("test -f hello.txt", script);
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    s.write_project("scratch", "test -f hello.txt", "");
    let d = s.start();
    let t = file_task(&d, "explored on a");
    wait_for("the explore step on a", 90, || {
        d.chosen_account(t).as_deref() == Some("a")
    });
    limit(&d, "a");
    std::fs::write(gate.path().join("go"), "").unwrap();
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(d.chosen_account(t).as_deref(), Some("b"));
}

#[test]
fn with_one_session_free_the_first_by_rank_moves_and_the_others_follow() {
    let gate = tempfile::Builder::new()
        .prefix("mv")
        .tempdir_in("/tmp")
        .unwrap();
    let explore = json!([
        {"sh": gate_loop(&gate.path().join("go"), "0.2")},
        {"call": {"tool": "submit_plan", "args": {
            "summary": "add hello.txt", "files": ["hello.txt"], "approach": "write the file",
            "acceptance_criteria": ["hello.txt exists"]}}}
    ]);
    let script = json!({"steps": {"explore": [explore], "develop": [develop_turn()]}});
    let s = Scratch::new("test -f hello.txt", script);
    std::fs::write(
        s.config_dir.join("providers.toml"),
        PROVIDERS.replacen("sessions = 1", "sessions = 3", 1),
    )
    .unwrap();
    s.write_project("scratch", "test -f hello.txt", "");
    let d = s.start();
    // Both held: the three are admitted on `a` and wait at its gate.
    limit(&d, "b");
    limit(&d, "a");
    let first = file_task(&d, "one");
    let second = file_task(&d, "two");
    let urgent = file_task(&d, "three");
    d.emit(EventKind::TrackerEdited {
        task: urgent,
        title: "three".into(),
        body: "Please do: three".into(),
        priority: Priority::Urgent,
    })
    .unwrap();
    wait_for("three provider waits", 90, || {
        d.provider_waits.all().len() == 3
    });
    // `b` opens in the middle of a pass, after the first by rank was refused it: the sessions
    // ranked behind must not take it (s4646).
    let now = mason_daemon::daemon::now_ms();
    moves::auto_observed(&d, urgent.0, now, &|_| {
        mason_daemon::holds::release(&d, "b", "test").unwrap();
    });
    for t in [first, second] {
        assert!(d.provider_waits.moving(t.0).is_none());
    }
    wait_for("the first by rank to move", 90, || {
        d.chosen_account(urgent).as_deref() == Some("b")
            && d.provider_waits.get(urgent.0).is_none()
            && d.provider_waits.moving(urgent.0).is_none()
    });
    wait_for("the others to stay on a", 90, || {
        [first, second].iter().all(|t| {
            d.chosen_account(*t).as_deref() == Some("a") && d.provider_waits.moving(t.0).is_none()
        })
    });
    // Its session holds the one free place (it sits at the explore gate).
    assert_eq!(moves::offered(&d, first.0), None);
    let since = mason_daemon::daemon::now_ms();
    assert!(!moves::auto(&d, first.0, since));
    for t in [first, second] {
        assert_eq!(d.chosen_account(t).as_deref(), Some("a"));
        assert!(d.provider_waits.moving(t.0).is_none());
    }
    std::fs::write(gate.path().join("go"), "").unwrap();
    for t in [urgent, first, second] {
        wait_state(&d, t, State::Landed, 180);
        assert_eq!(d.chosen_account(t).as_deref(), Some("b"));
    }
}
