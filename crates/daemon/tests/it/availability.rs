// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1643: `ProviderStatus` carries one availability answer per account. A real daemon
//! with one fake account shows it accepting, then paused with its reason and no end time,
//! then waiting with the reset time, then accepting again once the hold is cleared.

use crate::support;
use mason_daemon::views::Ctx;
use mason_daemon::Daemon;
use mason_store::AccountHold;
use std::sync::Arc;
use support::*;

fn status(d: &Arc<Daemon>) -> mason_protocol::ProviderStatus {
    let w = d.world().unwrap();
    Ctx::new(d, &w)
        .usage()
        .providers
        .into_iter()
        .find(|p| p.name == "claude")
        .unwrap()
}

fn hold(kind: &str, until_ms: Option<u64>) -> AccountHold {
    AccountHold {
        account: "claude".into(),
        kind: kind.into(),
        why: format!("{kind} for the test"),
        since_ms: 0,
        until_ms,
        backoff_ms: 0,
        probe_ms: u64::MAX / 2,
        by: "test".into(),
    }
}

#[test]
fn availability_follows_the_hold() {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    let d = s.start();
    let a = status(&d);
    assert_eq!(a.availability, "accepting");
    assert!(!a.has_available_until && !a.costs_extra_now);

    d.store.put_account_hold(hold("manual", None)).unwrap();
    let a = status(&d);
    assert_eq!(a.availability, "paused");
    assert!(!a.has_available_until);
    assert!(a.availability_reason.contains("manual for the test"));

    let far = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64)
        + 3_600_000;
    d.store.put_account_hold(hold("limit", Some(far))).unwrap();
    let a = status(&d);
    assert_eq!(a.availability, "waiting");
    assert_eq!((a.has_available_until, a.available_until_ms), (true, far));

    d.store.clear_account_hold("claude").unwrap();
    assert_eq!(status(&d).availability, "accepting");
}
