// SPDX-License-Identifier: GPL-3.0-or-later

//! #3141 (throughput plan D4): an open debt `repay_after` past its task's landing gets a repay
//! task, oldest first, with at most `max_repay_tasks` open. The clock is the `repay_after` knob
//! (zero: every landed debt is due; an hour: none is); nothing waits for time to pass. Claims
//! are paused so a filed task stays filed.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use mason_landing::git;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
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

fn world(after: Duration, max: usize) -> (Scratch, Arc<Daemon>, TaskId) {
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
        c.debt_interval = Duration::ZERO;
        c.debt_pay = mason_daemon::config::DebtPay::Repay;
        c.repay_after = after;
        c.max_repay_tasks = max;
        // The limit is the configured one, whatever the hour: no reserved share here (#3301).
        c.debt_budget.min_share_day = 0.0;
        c.debt_budget.min_share_night = 0.0;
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

/// An open debt whose task's commit is on the base.
fn landed_debt(d: &Arc<Daemon>, t: TaskId) -> u64 {
    let p = d.project(d.project_id_by_name("scratch").unwrap()).unwrap();
    let tip = git::run(&p.path, &["rev-parse", &p.base_ref()])
        .unwrap()
        .trim()
        .to_string();
    let id = d
        .store
        .add_debt(t.0, "scratch", "suite:checks", "skipped", "brian", false, 0)
        .unwrap();
    d.store.set_debt_landed(id, &tip).unwrap();
    id
}

#[test]
fn an_old_open_debt_gets_a_repay_task() {
    let (_s, d, t) = world(Duration::ZERO, 3);
    let id = landed_debt(&d, t);
    let filed = mason_daemon::repay::file_due(&d);
    assert_eq!(filed.len(), 1, "{filed:?}");
    assert_eq!(mason_daemon::repay::open_task_for(&d, id), Some(filed[0]));
    // A second pass files nothing more for the same debt.
    assert!(mason_daemon::repay::file_due(&d).is_empty());
}

#[test]
fn a_debt_younger_than_repay_after_gets_none() {
    let (_s, d, t) = world(Duration::from_secs(10 * 365 * 24 * 3600), 3);
    let id = landed_debt(&d, t);
    assert!(mason_daemon::repay::file_due(&d).is_empty());
    assert_eq!(mason_daemon::repay::open_task_for(&d, id), None);
}

#[test]
fn no_more_than_the_limit_of_repay_tasks_are_open() {
    let (_s, d, t) = world(Duration::ZERO, 2);
    let ids: Vec<u64> = (0..4).map(|_| landed_debt(&d, t)).collect();
    let filed = mason_daemon::repay::file_due(&d);
    assert_eq!(filed.len(), 2, "{filed:?}");
    // Oldest first.
    assert!(mason_daemon::repay::open_task_for(&d, ids[0]).is_some());
    assert!(mason_daemon::repay::open_task_for(&d, ids[1]).is_some());
    assert!(mason_daemon::repay::open_task_for(&d, ids[2]).is_none());
    // At the limit: a further pass files nothing.
    assert!(mason_daemon::repay::file_due(&d).is_empty());
}

#[test]
fn debt_list_names_each_debts_repay_task() {
    let (_s, d, t) = world(Duration::ZERO, 3);
    let (a, b) = (landed_debt(&d, t), landed_debt(&d, t));
    let filed = mason_daemon::repay::file_due(&d);
    assert_eq!(filed.len(), 2);
    let list = list(&d);
    let of = |id: u64| {
        list.iter()
            .find(|x| x["id"] == json!(id))
            .map(|x| x["repay_task"].clone())
            .unwrap()
    };
    assert_eq!(of(a), json!(filed[0]), "{list:?}");
    assert_eq!(of(b), json!(filed[1]), "{list:?}");
}

fn list(d: &Arc<Daemon>) -> Vec<Value> {
    let d = d.clone();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .uri("/debts?open=1")
                .body(axum::body::Body::empty())
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            let v: Value = serde_json::from_slice(&bytes).unwrap();
            v["debts"].as_array().cloned().unwrap_or_default()
        })
}
