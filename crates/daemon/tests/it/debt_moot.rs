// SPDX-License-Identifier: GPL-3.0-or-later

//! s1619 (decision 1609): debts that could never close now do. A tried CI debt is tried again
//! once `debt_red_backoff` has passed; the debts of a canceled task whose branch never merged
//! close as moot (not proven), and a revived task is then tested in full; a canceled task whose
//! commit is on the base keeps its debts; a no-effect `step:` debt closes. Nothing here waits
//! for time to pass: the tried time is written as long ago or as now.

use crate::support;
use mason_core::*;
use mason_daemon::suites::{self, ALL_TESTS};
use mason_daemon::Daemon;
use mason_landing::git;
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

/// A daemon whose claims are paused, so a filed task stays filed, and the task.
fn world() -> (Scratch, Arc<Daemon>, TaskId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            ("checks.sh", "echo 1..1\necho 'ok 1 - a'\n"),
        ],
        "setup",
    );
    let d = s.start_with(|c| {
        c.debt_interval = std::time::Duration::ZERO;
        c.debt_red_backoff = std::time::Duration::from_secs(3600);
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: "t".into(),
            body: "b".into(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    let t = a
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap();
    (s, d, t)
}

fn tip(d: &Arc<Daemon>) -> String {
    let p = d.project(d.project_id_by_name("scratch").unwrap()).unwrap();
    git::run(&p.path, &["rev-parse", &p.base_ref()])
        .unwrap()
        .trim()
        .to_string()
}

fn debt(d: &Arc<Daemon>, t: TaskId, scope: &str) -> u64 {
    d.store
        .add_debt(t.0, "scratch", scope, "skipped", "brian", false, 0)
        .unwrap()
}

fn row(d: &Arc<Daemon>, id: u64) -> mason_store::DebtRow {
    d.store
        .debts(None, false)
        .unwrap()
        .into_iter()
        .find(|r| r.id == id)
        .unwrap()
}

fn cancel(d: &Arc<Daemon>, t: TaskId) {
    d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
}

#[test]
fn a_tried_ci_debt_is_picked_again_once_the_backoff_has_passed_and_not_before() {
    let (_s, d, t) = world();
    let id = debt(&d, t, "ci:ci");
    d.store.set_debt_landed(id, &tip(&d)).unwrap();
    // Never tried: due.
    assert_eq!(suites::next_due_debt(&d), Some((id, None)));
    // Tried just now (the clock is the daemon's own): the backoff holds it back.
    d.store
        .debt_tried(id, mason_daemon::daemon::now_ms())
        .unwrap();
    assert_eq!(suites::next_due_debt(&d), None);
    // Tried long ago: due again.
    d.store.debt_tried(id, 1).unwrap();
    assert_eq!(suites::next_due_debt(&d), Some((id, None)));
}

#[test]
fn canceling_an_unlanded_task_closes_its_debts_as_moot_and_a_revive_leaves_no_skip() {
    let (_s, d, t) = world();
    let a = debt(&d, t, "suite:checks");
    let b = debt(&d, t, ALL_TESTS);
    // Not canceled: both stay.
    assert_eq!(suites::settle_debts(&d), 0);
    cancel(&d, t);
    assert_eq!(suites::settle_debts(&d), 2);
    for id in [a, b] {
        let r = row(&d, id);
        assert_eq!(r.status, "paid");
        assert!(r.how.starts_with("moot:"), "{}", r.how);
        assert_eq!(r.last_result, "moot");
    }
    assert!(d.store.debts(Some(t.0), true).unwrap().is_empty());
    // Revived: no open debt, so no skip is in effect and the task is tested in full.
    d.emit(EventKind::Revived { task: t }).unwrap();
    assert_ne!(d.world().unwrap().tasks[&t].state, State::Canceled);
    assert!(d.store.debts(Some(t.0), true).unwrap().is_empty());
}

#[test]
fn a_canceled_task_whose_commit_is_on_the_base_keeps_its_debts() {
    let (_s, d, t) = world();
    let p = d.project(d.project_id_by_name("scratch").unwrap()).unwrap();
    // Its branch is (still) there and the base holds its commit: it did merge.
    git::run(&p.path, &["branch", &p.branch(t.0), &tip(&d)]).unwrap();
    let a = debt(&d, t, "suite:checks");
    cancel(&d, t);
    suites::settle_debts(&d);
    let r = row(&d, a);
    assert_eq!(r.status, "open", "{}", r.how);
    // A debt already proven landed stays too, branch or no.
    let t2 = t;
    let b = debt(&d, t2, ALL_TESTS);
    d.store.set_debt_landed(b, &tip(&d)).unwrap();
    suites::settle_debts(&d);
    assert_eq!(row(&d, b).status, "open");
}

#[test]
fn an_open_step_debt_with_no_effect_is_closed_as_moot() {
    let (_s, d, t) = world();
    let a = debt(&d, t, "step:develop");
    let b = debt(&d, t, "step:test");
    suites::settle_debts(&d);
    let r = row(&d, a);
    assert_eq!(r.status, "paid");
    assert!(r.how.starts_with("moot:"), "{}", r.how);
    // The Test step's skip has an effect and is not closed here.
    assert_eq!(row(&d, b).status, "open");
}
