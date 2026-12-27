// SPDX-License-Identifier: GPL-3.0-or-later

//! A step waiting for a test-suite slot beside its own lease (a base check) is not a silent
//! host (#4106). The wait is only in the task's log, not in the broker's snapshot.

use crate::health::{submit, world};
use mason_daemon::health;
use serde_json::json;

const MIN: u64 = 60_000;

#[test]
fn a_base_check_slot_wait_is_not_a_silent_host() {
    let (_s, d, t, _g) = world(submit(json!({
        "summary": "quiet", "false_alarm": {"finding": "stuck:host", "why": "x"}
    })));
    crate::support::wait_for("the task has no open wait", 60, || {
        !d.world().unwrap().waits.contains_key(&t)
    });
    let host = format!("stuck:host:{}", t.0);
    let keys = |at: u64| -> Vec<String> {
        health::report(&d, at)
            .1
            .into_iter()
            .map(|f| f.key)
            .collect()
    };
    // The control: the same silent step with no wait.
    let now = mason_daemon::daemon::now_ms() + 58 * MIN;
    assert!(keys(now).contains(&host), "{:?}", keys(now));
    d.emit(mason_core::EventKind::WaitStarted {
        task: t,
        on: "base check: Waiting for test-suite slot: 4th in line".into(),
        class: Some("test-suite".into()),
    })
    .unwrap();
    let since = d.world().unwrap().waits[&t].since.0;
    let found = keys(since + 58 * MIN);
    assert!(!found.contains(&host), "{found:?}");
    assert!(
        !found.contains(&format!("stuck:task:{}", t.0)),
        "{found:?}"
    );
    let found = keys(since + 121 * MIN);
    assert!(!found.contains(&host), "{found:?}");
    assert!(
        found.contains(&format!("stuck:wait:{}", t.0)),
        "{found:?}"
    );
}
