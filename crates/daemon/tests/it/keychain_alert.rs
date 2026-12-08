// SPDX-License-Identifier: GPL-3.0-or-later

//! s1800: an alert can carry a command to copy. It is stored with the alert, served in the
//! `/alerts` JSON (empty for every other alert), and gone with the alert.

use crate::support;
use mason_daemon::http::alert_json;
use mason_daemon::{attention, notify};
use serde_json::json;
use std::time::Duration;
use support::*;

const KEY: &str = "node:n1:keychain-locked";
const CMD: &str = "sudo -u masonnode -H security unlock-keychain /Users/masonnode/Library/Keychains/mason-signing.keychain-db";

#[test]
fn an_alerts_command_is_stored_served_and_cleared_with_it() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start_with(|c| c.reload_interval = Duration::from_secs(3600));
    // An alert of an existing kind has no command.
    attention::pause(&d, "", "all", "brian", 3600).unwrap();
    attention::sync_alerts(&d);
    let rows = notify::live_alerts(&d, true).unwrap();
    let paused = rows
        .iter()
        .find(|a| a.kind == "paused")
        .expect("paused alert");
    assert_eq!(alert_json(paused)["command"], "");
    // One with a command carries it.
    d.store
        .sync_alerts(
            &[(KEY.into(), "keychain-locked".into(), "locked".into())],
            1_000,
        )
        .unwrap();
    d.store
        .set_alert_commands(&[(KEY.into(), CMD.into())])
        .unwrap();
    let rows = d.store.alerts(true).unwrap();
    let a = rows.iter().find(|a| a.key == KEY).unwrap();
    assert_eq!(alert_json(a)["command"], CMD);
    assert_eq!(alert_json(a)["kind"], "keychain-locked");
    // A pass in which no node has one empties it: the command lasts as long as the condition.
    d.store.set_alert_commands(&[]).unwrap();
    let rows = d.store.alerts(true).unwrap();
    assert_eq!(
        alert_json(rows.iter().find(|a| a.key == KEY).unwrap())["command"],
        ""
    );
}
