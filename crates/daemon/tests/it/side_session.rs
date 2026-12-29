// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2930: one gate for the side sessions (conflict, fix, challenger, refine, critic,
//! validation). A held or paused account starts none of them (validation waits), a limit end holds
//! the account, and their tokens reach the task's budget. No clock, no network.

use crate::support::*;
use mason_adapters::runner::{HoldReason, TokenTotals};
use mason_core::*;
use mason_daemon::challenge::{self, Challenge, Verdict};
use mason_daemon::conflictagent::SessionResolver;
use mason_daemon::holds::{self, SideKind};
use mason_landing::agent::{ConflictAgent, End, Request};
use serde_json::{json, Value};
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

// ---- task 4593: another account takes the side session --------------------------------------

const TWO: &str =
    "[provider.side]\nadapter = \"claude\"\nbilling = \"subscription\"\npriority = 1\n\
     [provider.other]\nadapter = \"claude\"\nbilling = \"subscription\"\npriority = 2\n";

fn answer_turn() -> Value {
    json!([
        {"rate_limit": {"status": "allowed", "window": "five_hour", "utilization": 0.2}},
        {"call": {"tool": "submit_challenge", "args": {"verdict": "holds", "reason": "it does",
            "evidence": ["hello.txt"]}}}
    ])
}

fn quiet_turn() -> Value {
    json!([{"rate_limit": {"status": "allowed", "window": "five_hour", "utilization": 0.2}}])
}

fn refused_turn() -> Value {
    json!([
        {"sh": "echo partial > partial.txt"},
        {"result": {"is_error": true, "text": "You've hit your limit", "api_error_status": 429}}
    ])
}

struct Two {
    s: Scratch,
    d: Arc<mason_daemon::Daemon>,
    pid: ProjectId,
    task: TaskId,
}

fn two(extra: &str, chat: Vec<Value>, challenge: Vec<Value>) -> Two {
    let script = json!({"steps": {"chat": chat, "challenge": challenge}});
    let s = Scratch::new("test -f hello.txt", script);
    std::fs::write(s.config_dir.join("providers.toml"), TWO).unwrap();
    s.write_project("scratch", "test -f hello.txt", extra);
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    let task = file_task(&d, "side sessions");
    Two { s, d, pid, task }
}

impl Two {
    fn conflict(&self) -> End {
        SessionResolver::new(self.d.clone(), self.pid).resolve(&Request {
            task: self.task.0,
            wt: &self.s.repo,
            files: vec![],
            context: String::new(),
            deadline: Duration::from_secs(60),
        })
    }

    /// A deferred kind: the challenger.
    fn challenge(&self) -> Challenge {
        let p = self.d.project(self.pid).unwrap().clone();
        challenge::run(&self.d, &p, &self.s.repo, Some(self.task), "x", "judge it")
    }

    /// The accounts of the recorded token rows.
    fn billed(&self) -> Vec<String> {
        let rows = self.d.store.usage_runs_since(0).unwrap();
        rows.into_iter().map(|r| r.account).collect()
    }

    fn has_snapshot(&self, account: &str) -> bool {
        let latest = self.d.store.usage_latest().unwrap();
        latest.iter().any(|(a, _, _)| a == account)
    }
}

#[test]
fn a_held_account_sends_side_sessions_to_the_open_one() {
    let w = two(
        "accounts = [\"side\", \"other\"]",
        vec![quiet_turn()],
        vec![answer_turn()],
    );
    holds::pause(&w.d, "side", "owner", None, "paused for the test").unwrap();
    assert_eq!(w.conflict(), End::Done);
    let c = w.challenge();
    assert_eq!(c.verdict, Verdict::Holds, "{}", c.reason);
    assert_eq!(w.billed(), ["other", "other"]);
    assert!(w.has_snapshot("other"));
    assert!(!w.has_snapshot("side"));
}

#[test]
fn with_no_account_that_accepts_side_sessions_behave_as_before() {
    for extra in ["accounts = [\"side\", \"other\"]", "account = \"side\""] {
        let w = two(extra, vec![quiet_turn()], vec![answer_turn()]);
        holds::pause(&w.d, "side", "owner", None, "paused for the test").unwrap();
        // A pinned project does not leave its account, whether the other is open or not.
        if !extra.starts_with("account =") {
            holds::pause(&w.d, "other", "owner", None, "paused for the test").unwrap();
        }
        let End::Failed(why) = w.conflict() else {
            panic!("{extra}: a conflict session started")
        };
        assert!(why.contains("no session started"), "{why}");
        let c = w.challenge();
        assert!(c.reason.contains("deferred"), "{}", c.reason);
        assert!(w.billed().is_empty());
    }
}

#[test]
fn a_session_refused_by_a_limit_runs_once_more_on_the_other_account() {
    let w = two(
        "accounts = [\"side\", \"other\"]",
        vec![refused_turn(), quiet_turn()],
        vec![refused_turn(), answer_turn()],
    );
    assert_eq!(w.conflict(), End::Done);
    let h = holds::hold_of(&w.d, "side").expect("held after the limit");
    assert_eq!(h.kind, "limit");
    // The second attempt started from the worktree as the first found it.
    assert!(!w.s.repo.join("partial.txt").exists());
    assert!(w.billed().contains(&"other".to_string()));

    holds::release(&w.d, "side", "owner").unwrap();
    let c = w.challenge();
    assert_eq!(c.verdict, Verdict::Holds, "{}", c.reason);
    assert!(holds::hold_of(&w.d, "side").is_some());
    assert!(holds::hold_of(&w.d, "other").is_none());
}
