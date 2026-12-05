// SPDX-License-Identifier: GPL-3.0-or-later

//! A project on the opencode adapter, driven by `fake-opencode`: a 429 with a `retry-after`
//! becomes an account hold that carries the reset, the task waits without failing, and it
//! lands once the account is released (task 1637). No network, no real CLI.

#![cfg(unix)]

use crate::support::*;
use mason_core::*;
use mason_daemon::daemon::now_ms;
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
        "[provider.oc]\nadapter = \"opencode\"\nbilling = \"free\"\n",
    )
    .unwrap();
    let d = s.start();
    let t = file_task(&d, "Hit the free tier's limit");
    let before = now_ms();
    wait_for("an account hold with a reset", 90, || {
        d.store
            .account_holds()
            .unwrap_or_default()
            .iter()
            .any(|h| h.kind == "limit")
    });
    let h = d.store.account_holds().unwrap().remove(0);
    let until = h.until_ms.expect("the reset was read from the headers");
    assert!(
        until >= before + 3_500_000 && until <= now_ms() + 3_700_000,
        "until {until}, now {before}"
    );
    assert_eq!(
        d.world().unwrap().tasks[&t].failures,
        0,
        "a hold is no failure"
    );
    mason_daemon::holds::release(&d, &h.account, "test").unwrap();
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(d.world().unwrap().tasks[&t].failures, 0);
}
