// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 2907: the owner's Move overrides the project's pin. The project is pinned to account
//! `a` (`account = "a"`); its session waits at `a`'s limit; a forced move restarts it on `b`, with
//! a hand-off note that names the pin. The automatic move is refused: it keeps the pin. Nothing
//! timed.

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
    s.write_project("scratch", "test -f hello.txt", "account = \"a\"");
    let d = s.start_with(cfg);
    (s, d, prompts)
}

fn waits_at_limit(d: &Arc<mason_daemon::daemon::Daemon>, t: TaskId) {
    wait_for("the session to wait at the limit", 90, || {
        d.provider_waits.get(t.0).is_some()
    });
}

#[test]
fn an_owner_move_restarts_a_pinned_task_on_the_other_account() {
    let (_s, d, prompts) = world(|_| {});
    let t = file_task(&d, "pinned");
    waits_at_limit(&d, t);
    // The automatic move keeps the pin: nothing else accepts.
    assert!(moves::request(&d, t.0, None, false).is_err());
    assert!(d.provider_waits.moving(t.0).is_none());
    // The owner's move leaves it.
    assert_eq!(moves::offered(&d, t.0).as_deref(), Some("b"));
    assert_eq!(moves::request(&d, t.0, None, true).as_deref(), Ok("b"));
    wait_state(&d, t, State::Landed, 90);
    let note = std::fs::read_to_string(prompts.path().join("moved")).unwrap();
    assert!(
        note.contains("moved from account a to b") && note.contains("pinned to a"),
        "{note}"
    );
}
