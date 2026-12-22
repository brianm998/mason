// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #3233: a repay task's run asks for runners as task work, not against the debt cap; `skip` on
//! a repay task is refused; and a testing pause of scope `all` files no new repay task. State is
//! polled; nothing here checks how long anything took. The runner-unit grant itself is proved
//! in `sched::tests::a_repay_lease_is_not_counted_against_the_debt_cap`; this suite has no
//! GitHub, so it proves the daemon path: the payment starts and pays with the debt cap full.

use crate::support;
use mason_core::*;
use mason_daemon::{suites, testing_pause, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["checks"]
uses = { compile = 1 }
on_red = "develop"
max_rounds = 4
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("false", json!({"steps": {}}));
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            ("checks.sh", "echo 1..1\necho 'ok 1 - a'\n"),
        ],
        "setup",
    );
    let d = s.start();
    (s, d)
}

fn owed_debt(d: &Arc<Daemon>) -> u64 {
    d.store
        .add_debt(1, "scratch", "suite:checks", "owed", "brian", false, 1)
        .unwrap()
}

fn pay(d: &Arc<Daemon>, debt: u64) -> Value {
    mason_daemon::repay::request(d, debt, "brian")
}

#[test]
fn a_repay_task_starts_while_another_debt_run_holds_a_unit() {
    let (_s, d) = world();
    // Another debt run holds the whole `gha-debt` cap.
    d.broker.set_pool_units(mason_scheduler::GHA_DEBT, 4);
    let _other = d
        .broker
        .acquire(
            TaskId(900),
            "debt run",
            mason_scheduler::Rank::new(false, 0, 0, 900, 900, false).debt(),
            mason_scheduler::Needs::of(&[(mason_scheduler::GHA_DEBT, 4)]),
            &|| true,
            &mut |_| {},
        )
        .unwrap();
    let debt = owed_debt(&d);
    let a = pay(&d, debt);
    let t = TaskId(a["repay_task"].as_u64().expect("a repay task"));
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(d.store.debt(debt).unwrap().unwrap().status, "paid");
}

#[test]
fn skip_on_a_repay_task_is_refused_with_the_reason() {
    let (_s, d) = world();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let debt = owed_debt(&d);
    let a = pay(&d, debt);
    let t = TaskId(a["repay_task"].as_u64().expect("a repay task"));
    let before = d.store.debts(None, false).unwrap().len();
    for scope in [suites::ALL_TESTS, "suite:checks", "step:test"] {
        let e = suites::skip(&d, t, scope, "slow", "brian", false).unwrap_err();
        assert!(e.contains("cancel"), "{e}");
        assert!(e.contains("mason debt waive"), "{e}");
    }
    assert_eq!(d.store.debts(None, false).unwrap().len(), before);
}

#[test]
fn no_repay_task_is_filed_during_a_testing_pause_of_scope_all() {
    let s = Scratch::new("false", json!({"steps": {}}));
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            ("checks.sh", "echo 1..1\necho 'ok 1 - a'\n"),
        ],
        "setup",
    );
    let d = s.start_with(|c| {
        c.debt_pay = mason_daemon::config::DebtPay::Repay;
        c.repay_after = std::time::Duration::ZERO;
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    let p = d.project(pid).unwrap();
    let tip = mason_landing::git::run(&p.path, &["rev-parse", &p.base_ref()])
        .unwrap()
        .trim()
        .to_string();
    let debt = owed_debt(&d);
    d.store.set_debt_landed(debt, &tip).unwrap();
    let owner = d.cfg.owner_names[0].clone();
    testing_pause::start(
        &d,
        pid,
        "all",
        "until_empty",
        &[],
        2,
        "queue is long",
        &owner,
        mason_daemon::daemon::now_ms(),
    )
    .unwrap();
    assert!(mason_daemon::repay::file_due(&d).is_empty());
    assert_eq!(mason_daemon::repay::open_task_for(&d, debt), None);
}
