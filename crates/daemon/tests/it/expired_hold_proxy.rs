// SPDX-License-Identifier: GPL-3.0-or-later

//! The expired-hold deadlock: an account hold whose reset has passed was still skipped by the
//! proxy, so no task reached the gate that clears it. One fake account: a hold that ended is
//! chosen, one that has not ended is waited on. Nothing is timed.
//!
//! And a hold with no reset time (#4590): once its check is due, the account takes one task,
//! which claims the probe, although no task of its own waits on it.

use crate::support::*;
use mason_core::*;
use mason_daemon::daemon::Daemon;
use mason_daemon::holds;
use mason_store::AccountHold;
use serde_json::json;
use std::sync::Arc;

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

const PROVIDERS: &str =
    "[provider.a]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 2\npriority = 1\n\
     [provider.b]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 2\npriority = 2\n";

/// A backoff long enough that no second check falls due while a test runs.
const BACKOFF_MS: u64 = 10 * 60 * 1000;

fn unknown_reset() -> AccountHold {
    AccountHold {
        account: "a".into(),
        kind: "limit".into(),
        why: "usage limit".into(),
        since_ms: 0,
        until_ms: None,
        backoff_ms: BACKOFF_MS,
        probe_ms: 0,
        by: "test".into(),
    }
}

fn two_accounts(script: serde_json::Value) -> Scratch {
    let s = Scratch::new("test -f hello.txt", script);
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    s
}

fn account_of(d: &Arc<Daemon>, t: TaskId) -> Option<String> {
    d.chosen_account(t)
}

#[test]
fn a_due_check_takes_exactly_one_queued_task_and_an_answer_lifts_the_hold() {
    let gates = tempfile::tempdir().unwrap();
    let go = gates.path().join("go");
    let _open = OpenOnDrop(go.clone());
    // No session answers until the gate opens, so the probe is still running while we look.
    let mut explore = explore_turn().as_array().unwrap().clone();
    explore.insert(0, json!({"sh": gate_loop(&go, "0.05")}));
    let mut script = unique_script();
    script["steps"]["explore"] = json!([explore]);
    let s = two_accounts(script);
    let d = s.start();
    d.store.put_account_hold(unknown_reset()).unwrap();
    let (t1, t2) = d.with_admission_held(|| (file_task(&d, "first"), file_task(&d, "second")));

    let mut chosen = [account_of(&d, t1).unwrap(), account_of(&d, t2).unwrap()];
    chosen.sort();
    assert_eq!(chosen, ["a", "b"], "one task checks a, the other goes to b");
    assert_eq!(d.probes.in_flight(), 1);
    assert!(
        holds::hold_of(&d, "a").is_some(),
        "unverified until answered"
    );

    std::fs::write(&go, "").unwrap();
    wait_for("the answered check to lift the hold", 60, || {
        holds::hold_of(&d, "a").is_none()
    });
    wait_state(&d, t1, State::Landed, 90);
    wait_state(&d, t2, State::Landed, 90);
}

#[test]
fn a_refused_check_holds_the_account_again_with_a_longer_backoff() {
    let refused = json!([{"result": {"is_error": true,
        "text": "You've hit your limit \u{b7} resets 3pm (America/Los_Angeles)",
        "api_error_status": 429}}]);
    let s = two_accounts(json!({"steps": {"explore": [refused]}}));
    // A long `move_after`: the refused task stays on `a` (by default it would move to `b`).
    let d = s.start_with(|c| c.move_after_ms = Some(3_600_000));
    d.store.put_account_hold(unknown_reset()).unwrap();
    let t = file_task(&d, "checks a");

    wait_for("the refusal to back off further", 60, || {
        holds::hold_of(&d, "a").is_some_and(|h| h.backoff_ms == 2 * BACKOFF_MS)
    });
    assert_eq!(account_of(&d, t).as_deref(), Some("a"));
    let h = holds::hold_of(&d, "a").unwrap();
    assert!(h.until_ms.is_none());
    assert!(holds::kept_from_routing(&h, h.probe_ms - 1, None));
}

#[test]
fn a_limit_hold_is_lifted_at_the_reset_of_the_fullest_short_window() {
    let s = two_accounts(json!({"steps": {}}));
    let d = s.start();
    let window = |id: &str, length: u64, used: f64, resets: u64| {
        json!({"id": id, "label": id, "length_secs": length, "utilization": used,
               "resets_at": resets, "state": "ok"})
    };
    let snapshot = json!({"windows": [
        window("five_hour", 18_000, 1.0, 2_000),
        window("other", 3_600, 0.2, 9_000),
        window("seven_day", 604_800, 1.0, 9_000),
    ]});
    d.store
        .put_usage_latest("a", 1, &snapshot.to_string())
        .unwrap();
    let held = |since_ms: u64| AccountHold {
        since_ms,
        probe_ms: u64::MAX,
        ..unknown_reset()
    };

    d.store.put_account_hold(held(1_000_000)).unwrap();
    assert!(matches!(
        holds::gate_at(&d, "a", 1, 1_999_999),
        holds::Gate::Wait(_)
    ));
    assert_eq!(holds::gate_at(&d, "a", 1, 2_000_000), holds::Gate::Open);
    assert!(holds::hold_of(&d, "a").is_none());

    d.store.put_account_hold(held(2_000_001)).unwrap();
    assert!(matches!(
        holds::gate_at(&d, "a", 1, 3_000_000),
        holds::Gate::Wait(_)
    ));
    assert!(
        holds::hold_of(&d, "a").is_some(),
        "that reset was before it"
    );
}
