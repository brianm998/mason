// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1645: a session waiting at a provider limit shows the wait, and can be moved to another
//! account. Two fake-claude accounts; the first turn hits a limit whose reset is an hour away, the
//! next turn (on the other account) records the prompt it was started with. No network, nothing
//! timed: the automatic move is asked at an injected clock.

use crate::support::*;
use mason_core::*;
use mason_daemon::moves;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

const PROVIDERS: &str =
    "[provider.a]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 1\npriority = 1\n\
     [provider.b]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 1\npriority = 2\n";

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
    let (_s, d, prompts) = world(|_| {});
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
    let (_s, d, _p) = world(|_| {});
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
    let hour = 3_600_000;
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
