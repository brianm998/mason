// SPDX-License-Identifier: GPL-3.0-or-later

//! The expired-hold deadlock: an account hold whose reset has passed was still skipped by the
//! proxy, so no task reached the gate that clears it. One fake account: a hold that ended is
//! chosen, one that has not ended is waited on. Nothing is timed.

use crate::support::*;
use mason_store::AccountHold;

fn limit(until_ms: u64) -> AccountHold {
    AccountHold {
        account: "claude".into(),
        kind: "limit".into(),
        why: "usage limit".into(),
        since_ms: 0,
        until_ms: Some(until_ms),
        backoff_ms: 0,
        probe_ms: 0,
        by: "test".into(),
    }
}

#[test]
fn the_proxy_picks_an_account_whose_hold_has_expired() {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    let d = s.start();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let t = file_task(&d, "choose after the reset");
    let choose = || {
        let w = d.world().unwrap();
        d.proxy_choice(&w, &w.tasks[&t])
    };

    d.store.put_account_hold(limit(now + 3_600_000)).unwrap();
    assert!(choose().account().is_none(), "a hold in force is waited on");

    d.store.put_account_hold(limit(1)).unwrap();
    assert_eq!(choose().account(), Some("claude"));
}
