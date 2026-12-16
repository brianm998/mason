// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2930: one gate for the side sessions (conflict, fix, challenger, refine, critic,
//! validation). A held or paused account starts none of them (validation waits), a limit end holds
//! the account, and their tokens reach the task's budget. No clock, no network.

use crate::support::*;
use mason_adapters::runner::{HoldReason, TokenTotals};
use mason_daemon::holds::{self, SideKind};
use std::sync::Arc;
use std::time::Duration;

fn daemon() -> (Scratch, Arc<mason_daemon::Daemon>) {
    let s = Scratch::new("test -f hello.txt", happy_script());
    std::fs::write(s.config_dir.join("c.env"), "ANTHROPIC_API_KEY=x\n").unwrap();
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.side]\nadapter = \"claude\"\nbilling = \"credits\"\n\
         monthly_credit_usd = 1000\ncycle_day = 15\nenv_file = \"c.env\"\n",
    )
    .unwrap();
    s.write_project("scratch", "test -f hello.txt", "account = \"side\"");
    let d = s.start();
    (s, d)
}

const KINDS: [SideKind; 5] = [
    SideKind::Conflict,
    SideKind::Fix,
    SideKind::Challenge,
    SideKind::Refine,
    SideKind::Critic,
];

#[test]
fn on_a_paused_account_no_side_session_starts() {
    let (_s, d) = daemon();
    holds::pause(&d, "side", "owner", None, "paused for the test").unwrap();
    for k in KINDS {
        assert!(
            holds::side_session(&d, "side", Some(5), k).is_err(),
            "{k:?} started on a paused account"
        );
    }
    // A side session never claims the probe.
    assert_eq!(d.probes.in_flight(), 0);
}

#[test]
fn validation_waits_at_the_gate_until_the_account_is_released() {
    let (_s, d) = daemon();
    holds::pause(&d, "side", "owner", None, "paused for the test").unwrap();
    let d2 = d.clone();
    let waiter = std::thread::spawn(move || {
        holds::side_session_with(
            &d2,
            "side",
            Some(5),
            SideKind::Validate,
            Duration::from_millis(5),
        )
        .is_ok()
    });
    holds::release(&d, "side", "owner").unwrap();
    // It returned a session (it waited), rather than skipping with an error.
    assert!(waiter.join().unwrap());
}

#[test]
fn a_limit_end_marks_the_account_held() {
    let (_s, d) = daemon();
    assert!(holds::hold_of(&d, "side").is_none());
    let sess = holds::side_session(&d, "side", Some(5), SideKind::Critic).unwrap();
    sess.ended_hold(&d, &HoldReason::UsageLimit { resets_at: None });
    let h = holds::hold_of(&d, "side").expect("held after a limit");
    assert_eq!(h.kind, "limit");
    assert!(holds::side_session(&d, "side", Some(5), SideKind::Refine).is_err());
}

#[test]
fn conflict_and_challenger_tokens_reach_the_task_budget() {
    let (_s, d) = daemon();
    let t = TokenTotals {
        input: Some(100),
        output: Some(50),
        ..Default::default()
    };
    for (kind, key) in [(SideKind::Conflict, "c1"), (SideKind::Challenge, "c2")] {
        let sess = holds::side_session(&d, "side", Some(77), kind).unwrap();
        sess.record(&d, "scratch", key, None, 10, &t);
    }
    let (used, _, _) = mason_daemon::task_budget::status(&d, mason_core::TaskId(77));
    assert_eq!(used.sessions, 2);
    assert_eq!(used.fresh, 300);
}
