// SPDX-License-Identifier: GPL-3.0-or-later

//! A diagnosis row is stored before its live folder moves to the numbered one. In that gap, the
//! number alone must still find the live key, so a chat opened under the key is the chat the number
//! finds (the flake in `chat_twice_returns_the_same_session`).

#![cfg(unix)]

use crate::support::*;
use mason_daemon::diagview;
use serde_json::json;

#[test]
fn number_finds_the_live_key_before_the_folder_moves() {
    let s = Scratch::new("true", happy_script());
    s.write_project("scratch", "true", "");
    let d = s.start_with(|_| {});
    let live = d.cfg.data_dir.join("diagnoses").join("live-9-9");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::write(
        live.join("meta.json"),
        json!({"key": "live-9-9", "task": 77, "started_ms": 1}).to_string(),
    )
    .unwrap();
    let n = d
        .store
        .add_diagnosis(77, "none", "{}", "none", 5, 0)
        .unwrap();
    let at = diagview::locate(&d, &n.to_string()).unwrap();
    assert_eq!(at.key.as_deref(), Some("live-9-9"));
    // Another task's diagnosis does not borrow it.
    let m = d
        .store
        .add_diagnosis(78, "none", "{}", "none", 6, 0)
        .unwrap();
    assert_eq!(diagview::locate(&d, &m.to_string()).unwrap().key, None);
}
