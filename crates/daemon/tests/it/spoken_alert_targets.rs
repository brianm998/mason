// SPDX-License-Identifier: GPL-3.0-or-later

//! Every announcement a monitor claims names the page it is about (task 2985).

use crate::support::Scratch;
use mason_daemon::{daemon::now_ms, notify};
use serde_json::json;
use std::time::Duration;

#[test]
fn announce_claim_returns_target_title_and_parts() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("star", "true", "");
    let d = s.start_with(|c| c.attention_interval = Duration::from_secs(3600));
    let now = now_ms();
    d.store
        .enqueue_announcement("landed:7", "landed", "Landed.", false, true, now)
        .unwrap();
    let got = notify::claim_at(&d, "monitor", false, now);
    let rows = got["announcements"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{got}");
    assert_eq!(rows[0]["target"], "mason://task/7");
    assert_eq!(rows[0]["title"], "Landed.");
    assert_eq!(rows[0]["parts"], json!([]));

    // Three spoken rows fold into one summary that keeps each part's target.
    let later = now + 10_000;
    for (key, kind, line) in [
        ("landed:11", "landed", "Eleven landed."),
        ("landed:12", "landed", "Twelve landed."),
        ("alert:failed:13:1:initial:01", "failed", "Thirteen failed."),
    ] {
        d.store
            .enqueue_announcement(key, kind, line, false, true, later)
            .unwrap();
    }
    let got = notify::claim_at(&d, "monitor", false, later);
    let rows = got["announcements"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{got}");
    let parts = rows[0]["parts"].as_array().unwrap();
    let targets: Vec<&str> = parts
        .iter()
        .map(|p| p["target"].as_str().unwrap())
        .collect();
    assert_eq!(
        targets,
        ["mason://task/11", "mason://task/12", "mason://task/13"]
    );
    assert_eq!(parts[2]["title"], "Thirteen failed.");
}
