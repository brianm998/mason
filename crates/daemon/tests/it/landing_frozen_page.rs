// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2923: a landing that stays frozen pages the owner, but only after `[notify]
//! frozen_page_after_min` and only once the recovery ladder has run out for the freeze's fix task.
//! The phone channels carry the page (once, and one reminder); with none set up the daemon speaks
//! even with a monitor connected; lifting the freeze clears it. The clock is passed in.

use crate::apns::{config, fake_apns, register, start, write_key};
use crate::support::*;
use mason_core::*;
use mason_daemon::daemon::now_ms;
use mason_daemon::{attention, notify, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;

const MIN: u64 = 60_000;
const KEY: &str = "landing-frozen:scratch";

fn live(d: &Arc<Daemon>) -> bool {
    attention::sync_alerts(d);
    d.store.alerts(true).unwrap().iter().any(|a| a.key == KEY)
}

/// The pushes of this alert kind the fake APNs has seen (the pause the test sets raises its own).
fn pages(seen: &crate::apns::Seen) -> Vec<Value> {
    seen.lock()
        .unwrap()
        .iter()
        .filter_map(|(_, b)| serde_json::from_str::<Value>(b).ok())
        .filter(|v| v["mason"]["kind"] == "landing_frozen")
        .collect()
}

fn file_fix(d: &Arc<Daemon>) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: "Fix the base".into(),
            body: "b".into(),
            priority: Priority::Urgent,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    a.effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap()
}

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "diagnose = false\n");
    let d = start(&s);
    attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn freeze(d: &Arc<Daemon>, age_min: u64, fix: Option<TaskId>) {
    d.store
        .set_freeze(
            "scratch",
            "smoke went red",
            fix.map(|t| t.0),
            now_ms() - age_min * MIN,
        )
        .unwrap();
}

#[test]
fn a_freeze_younger_than_the_delay_pages_nobody() {
    let (url, seen, _server) = fake_apns(200, "");
    let (s, d) = world();
    let (key, _) = write_key(&s, 0o600);
    config(&s, &key, &url, "[notify]\nfrozen_page_after_min = 60\n");
    register(&d, "phone", "owner", "aabbcc01", "sandbox");
    freeze(&d, 10, None);
    assert!(!live(&d), "no alert before the delay");
    notify::tick_at(&d, now_ms());
    notify::tick_at(&d, now_ms() + 20 * MIN);
    assert!(pages(&seen).is_empty(), "nothing was sent");
}

#[test]
fn a_freeze_older_than_the_delay_with_the_ladder_spent_pages_the_phone_once_and_reminds_once() {
    let (url, seen, _server) = fake_apns(200, "");
    let (s, d) = world();
    let (key, _) = write_key(&s, 0o600);
    config(&s, &key, &url, "[notify]\nfrozen_page_after_min = 60\n");
    register(&d, "phone", "owner", "aabbcc01", "sandbox");
    freeze(&d, 90, None);
    assert!(live(&d));
    let now = now_ms();
    for _ in 0..3 {
        notify::tick_at(&d, now);
    }
    {
        let got = pages(&seen);
        assert_eq!(got.len(), 1, "one delivery: {got:?}");
        let v = &got[0];
        let text = v["aps"]["alert"]["body"].as_str().unwrap().to_string();
        assert!(
            text.contains("smoke went red") && text.contains("no fix task"),
            "{text}"
        );
    }
    for _ in 0..3 {
        notify::tick_at(&d, now + 31 * MIN);
    }
    assert_eq!(pages(&seen).len(), 2, "one reminder, once");
    notify::tick_at(&d, now + 200 * MIN);
    assert_eq!(pages(&seen).len(), 2, "no second reminder");
}

#[test]
fn a_fix_task_that_is_still_moving_holds_the_page_back() {
    let (_s, d) = world();
    let fix = file_fix(&d);
    freeze(&d, 600, Some(fix));
    assert!(!live(&d), "the ladder still has the fix task");
    d.emit(EventKind::Canceled {
        task: fix,
        delete_branch: false,
    })
    .unwrap();
    assert!(live(&d), "a canceled fix task is not moving");
    let a = d
        .store
        .alerts(true)
        .unwrap()
        .into_iter()
        .find(|a| a.key == KEY)
        .unwrap();
    assert!(
        a.text.contains(&format!("fix task #{}", fix.0)) && a.text.contains("the ladder tried"),
        "{}",
        a.text
    );
}

#[test]
fn with_no_phone_channel_the_daemon_speaks_even_with_a_monitor_connected() {
    let (s, d) = world();
    let out = s.root.path().join("spoken.txt");
    std::fs::write(
        s.config_dir.join("notify.toml"),
        format!(
            "[speech]\ndaemon = true\ncommand = [\"sh\", \"-c\", \"echo \\\"$0\\\" >> {}\"]\n",
            out.display()
        ),
    )
    .unwrap();
    let now = now_ms();
    notify::claim_at(&d, "monitor", false, now);
    freeze(&d, 90, None);
    assert!(live(&d));
    notify::tick_at(&d, now);
    wait_for("the spoken page", 10, || {
        std::fs::read_to_string(&out).is_ok_and(|t| !t.trim().is_empty())
    });
    let said = std::fs::read_to_string(&out).unwrap();
    assert!(said.to_lowercase().contains("frozen"), "{said}");
    notify::tick_at(&d, now);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        std::fs::read_to_string(&out).unwrap().lines().count(),
        1,
        "said once"
    );
}

#[test]
fn lifting_the_freeze_clears_the_alert() {
    let (_s, d) = world();
    freeze(&d, 90, None);
    assert!(live(&d));
    d.store.clear_freeze("scratch").unwrap();
    assert!(!live(&d), "the alert clears with the freeze");
}
