// SPDX-License-Identifier: GPL-3.0-or-later

//! #1526 end to end: an account whose readings climb fast holds a queued task with the reason
//! shown, in one alert and in `mason usage`; once the window resets the task starts and lands.
//! Readings are injected; no timing is asserted.

use crate::support;
use mason_adapter_api::{UsageSnapshot, Window, WindowState};
use mason_core::*;
use mason_daemon::views::Ctx;
use std::time::{SystemTime, UNIX_EPOCH};
use support::*;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn snap(u: f64, at: u64, reset: u64) -> UsageSnapshot {
    UsageSnapshot {
        windows: vec![Window {
            id: "five_hour".into(),
            label: "5-hour".into(),
            length_secs: Some(18000),
            utilization: Some(u),
            resets_at: Some(reset),
            state: WindowState::Warning,
        }],
        observed_at: Some(at),
        ..Default::default()
    }
}

#[test]
fn a_climbing_window_holds_the_queue_until_it_resets() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    let d = s.start();
    let t = now();
    let reset = t + 4 * 3600;
    // 2% twelve minutes ago, 22% five minutes ago, 47% now.
    for (u, at) in [(0.02, t - 720), (0.22, t - 300), (0.47, t - 5)] {
        mason_daemon::usage::record_snapshot(&d, "claude", &snap(u, at, reset));
    }
    let id = file_task(&d, "Held by the pace");
    d.admit();
    let w = d.world().unwrap();
    assert_eq!(w.tasks[&id].state, State::Queued);
    let why = d
        .queued_wait_text(&w, &w.tasks[&id])
        .expect("a reason is shown on the waiting task");
    assert!(why.contains("usage window will not last"), "{why}");
    assert!(d.next_admission(&w).is_none());
    // One alert for the account, and `mason usage` says why admission is held.
    mason_daemon::attention::sync_alerts(&d);
    let alerts: Vec<_> = d
        .store
        .alerts(true)
        .unwrap()
        .into_iter()
        .filter(|a| a.key == "pace-hold:claude")
        .collect();
    assert_eq!(alerts.len(), 1);
    let v = Ctx::new(&d, &w).usage();
    let a = v.providers.iter().find(|p| p.name == "claude").unwrap();
    assert!(
        a.doing.contains("rising") && a.doing.contains("admission held"),
        "{}",
        a.doing
    );

    // The window resets: a new reset time, a low reading. The task starts and lands.
    mason_daemon::usage::record_snapshot(&d, "claude", &snap(0.01, now(), now() + 5 * 3600));
    d.admit();
    wait_state(&d, id, State::Landed, 120);
}

#[test]
fn a_climbing_account_is_used_when_the_other_is_held() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    std::fs::write(
        s.config_dir.join("providers.toml"),
        r#"
[provider.claude]
adapter = "claude"
sessions = 3
billing = "subscription"
priority = 1
[provider.spare]
adapter = "claude"
sessions = 3
billing = "subscription"
priority = 2
"#,
    )
    .unwrap();
    let d = s.start();
    let t = now();
    d.store
        .put_account_hold(mason_store::AccountHold {
            account: "claude".into(),
            kind: "limit".into(),
            why: "usage limit".into(),
            since_ms: t * 1000,
            until_ms: Some((t + 3600) * 1000),
            backoff_ms: 0,
            probe_ms: 0,
            by: "test".into(),
        })
        .unwrap();
    for (u, at) in [(0.02, t - 720), (0.22, t - 300), (0.47, t - 5)] {
        mason_daemon::usage::record_snapshot(&d, "spare", &snap(u, at, t + 4 * 3600));
    }
    // The alert says the account is used, not that new tasks are held on it.
    let alerts = mason_daemon::holds::alerts(&d);
    let (_, _, text) = alerts
        .iter()
        .find(|a| a.0 == "pace-hold:spare")
        .expect("the climbing account is still reported");
    assert!(text.contains("Climbing fast"), "{text}");
    assert!(
        text.contains("used because the other accounts are out"),
        "{text}"
    );
    assert!(!text.contains("Held"), "{text}");
    let id = file_task(&d, "Runs on the climbing account");
    d.admit();
    wait_state(&d, id, State::Landed, 120);
    assert_eq!(d.chosen_account(id).as_deref(), Some("spare"));
}
