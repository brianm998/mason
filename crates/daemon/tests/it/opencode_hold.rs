// SPDX-License-Identifier: GPL-3.0-or-later

//! A project on the opencode adapter, driven by `fake-opencode`: a 429 with a `retry-after`
//! becomes an account hold that carries the reset, the task waits without failing, and it
//! lands once the account is released (task 1637). The release waits for the session to
//! record its wait, so it cannot clear the hold between the session's two writes of it. No network, no real CLI.

#![cfg(unix)]

use crate::support::*;
use mason_core::*;
use serde_json::json;

#[test]
fn a_429_from_opencode_is_an_account_hold_with_its_reset_and_the_task_still_lands() {
    let limit = json!([{"http_error": {
        "status": 429,
        "message": "Rate limit exceeded: free-models-per-day",
        "headers": {"retry-after": "3600"}}}]);
    let script =
        json!({"steps": {"explore": [explore_turn()], "develop": [limit, develop_turn()]}});
    let s = Scratch::new("test -f hello.txt", script);
    s.write_project(
        "scratch",
        "test -f hello.txt",
        &format!(
            "provider = \"opencode\"\nopencode_bin = \"{}\"\n",
            bin("mason-adapters", "fake-opencode").display()
        ),
    );
    // The project file names the opencode stand-in and its script instead of claude's.
    let file = s.config_dir.join("projects/scratch.toml");
    let text = std::fs::read_to_string(&file)
        .unwrap()
        .replace("FAKE_CLAUDE_SCRIPT", "FAKE_OPENCODE_SCRIPT");
    std::fs::write(&file, text).unwrap();
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.oc]\nadapter = \"opencode\"\nbilling = \"free\"\nco_author = \"Qwen3-Coder <noreply@qwen.ai>\"\n",
    )
    .unwrap();
    let d = s.start();
    let t = file_task(&d, "Hit the free tier's limit");
    let found = std::cell::RefCell::new(None);
    wait_for("an account hold with a reset", 90, || {
        let hold = d
            .store
            .account_holds()
            .unwrap_or_default()
            .into_iter()
            .find(|h| h.kind == "limit");
        // The session writes the hold twice (usage snapshot, then session end); the wait is
        // recorded after both, so release only once it is there.
        let seen = hold.is_some() && d.provider_waits.get(t.0).is_some();
        if seen {
            *found.borrow_mut() = hold;
        }
        seen
    });
    let h = found.into_inner().expect("the limit hold was captured");
    assert!(h.until_ms.is_some(), "the reset was read from the headers");
    assert_eq!(h.kind, "limit");
    mason_daemon::holds::release(&d, &h.account, "test").unwrap();
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(d.world().unwrap().tasks[&t].failures, 0);
}
