// SPDX-License-Identifier: GPL-3.0-or-later

//! A limit wait with no reset time moves to another account after 5 minutes, not the full
//! `move_after`; one with a known reset keeps the full span. The clock is injected.

use crate::support::*;
use mason_core::*;
use mason_daemon::moves;
use serde_json::{json, Value};
use std::sync::Arc;

const PROVIDERS: &str =
    "[provider.a]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 1\npriority = 1\n\
     [provider.b]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 1\npriority = 2\n";

const HOUR: u64 = 3_600_000;
const FIVE_MIN: u64 = 5 * 60 * 1000;

fn limit_turn(resets_in: Option<u64>) -> Value {
    let mut rl = json!({"status": "rejected", "window": "five_hour",
        "windows": {"five_hour": {"utilization": 1.0, "status": "rejected"}}});
    if let Some(n) = resets_in {
        rl["resets_in"] = json!(n);
    }
    json!([
        {"say": "working"},
        {"rate_limit": rl},
        {"result": {"is_error": true, "text": "You've hit your limit", "api_error_status": 429}}
    ])
}

fn world(resets_in: Option<u64>) -> (Scratch, Arc<mason_daemon::daemon::Daemon>, TaskId, u64) {
    let script = json!({"steps": {
        "explore": [explore_turn()],
        "develop": [limit_turn(resets_in), [
            {"sh": TASK_SCRIPT_COMMIT},
            {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}
        ]]}});
    let s = Scratch::new("test -f hello.txt", script);
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    s.write_project("scratch", "test -f hello.txt", "");
    let d = s.start_with(|c| c.move_after_ms = Some(HOUR));
    let t = file_task(&d, "limited");
    wait_for("the session to wait at the limit", 90, || {
        d.provider_waits.get(t.0).is_some()
    });
    let since = d.provider_waits.get(t.0).unwrap().since_ms;
    (s, d, t, since)
}

#[test]
fn a_limit_wait_with_no_reset_time_moves_after_five_minutes() {
    let (_s, d, t, since) = world(None);
    assert!(d.provider_waits.get(t.0).unwrap().until_ms.is_none());
    assert!(!moves::auto(&d, t.0, since + FIVE_MIN - 1));
    assert!(moves::auto(&d, t.0, since + FIVE_MIN));
    wait_state(&d, t, State::Landed, 90);
}

#[test]
fn a_limit_wait_with_a_known_reset_still_waits_the_full_move_after() {
    let (_s, d, t, since) = world(Some(7200));
    assert!(d.provider_waits.get(t.0).unwrap().until_ms.is_some());
    assert!(!moves::auto(&d, t.0, since + FIVE_MIN));
    assert!(moves::auto(&d, t.0, since + HOUR));
    wait_state(&d, t, State::Landed, 90);
}
