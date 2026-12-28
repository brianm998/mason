// SPDX-License-Identifier: GPL-3.0-or-later

//! #3558: with `[debts] pay = "settle"` (the default) no repay task is filed on a timer and no
//! share is reserved; an owner's request and a recorded green still pay.

use crate::support;
use mason_daemon::suites;
use mason_daemon::Daemon;
use serde_json::json;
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

const WHOLE: &str = "full|checks|fast=false|narrow=whole";

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            ("checks.sh", "echo 1..1\necho 'ok 1 - a'\n"),
        ],
        "setup",
    );
    // The default pay mode, with every landed debt due.
    let d = s.start_with(|c| {
        c.debt_interval = std::time::Duration::ZERO;
        c.repay_after = std::time::Duration::ZERO;
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn tip(d: &Arc<Daemon>) -> String {
    let p = d.project(d.project_id_by_name("scratch").unwrap()).unwrap();
    crate::support::tip_of(&p.path, &p.base_ref())
}

fn landed_debt(d: &Arc<Daemon>, task: u64) -> u64 {
    let id = d
        .store
        .add_debt(
            task,
            "scratch",
            "suite:checks",
            "skipped",
            "brian",
            false,
            0,
        )
        .unwrap();
    d.store.set_debt_landed(id, &tip(d)).unwrap();
    id
}

#[test]
fn settle_mode_files_no_repay_task_for_a_day_old_debt() {
    let (_s, d) = world();
    assert_eq!(d.cfg.debt_pay, mason_daemon::config::DebtPay::Settle);
    let id = landed_debt(&d, 101);
    assert!(mason_daemon::repay::file_due(&d).is_empty());
    assert_eq!(mason_daemon::repay::open_task_for(&d, id), None);
}

#[test]
fn settle_mode_holds_no_debt_share() {
    let (_s, d) = world();
    landed_debt(&d, 101);
    d.broker.set_debt_share(Some(25));
    mason_daemon::repay::apply_share(&d);
    assert_eq!(d.broker.debt_share(), None);
    assert_eq!(
        mason_daemon::repay::budget_line(&d),
        "paid by greens only (pay = settle)"
    );
}

#[test]
fn settle_mode_still_files_a_repay_task_when_the_owner_asks() {
    let (_s, d) = world();
    let id = landed_debt(&d, 101);
    let r = mason_daemon::repay::request(&d, id, "brian");
    assert_eq!(r["filed"], json!(true), "{r}");
    assert_eq!(
        mason_daemon::repay::open_task_for(&d, id),
        r["repay_task"].as_u64()
    );
}

#[test]
fn settle_mode_still_settles_a_debt_from_a_recorded_green() {
    let (_s, d) = world();
    let id = landed_debt(&d, 101);
    let key = format!("101@{}", tip(&d));
    d.store
        .put_batch_run(
            "scratch",
            "b",
            &key,
            WHOLE,
            true,
            "{}",
            mason_daemon::daemon::now_ms(),
        )
        .unwrap();
    assert_eq!(suites::settle_debts(&d), 1);
    let row = d
        .store
        .debts(None, false)
        .unwrap()
        .into_iter()
        .find(|r| r.id == id)
        .unwrap();
    assert_eq!(row.status, "paid");
}
