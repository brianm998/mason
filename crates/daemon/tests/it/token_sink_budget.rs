// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2416: the task budget is enforced in the token sink while a session runs, and a refine
//! session counts toward it. No timing assertions: the tests wait on the task's state and on the
//! recorded rows.

use crate::support::*;
use mason_adapter_api::service::Item;
use mason_core::*;
use mason_daemon::config::TaskBudgetCfg;
use mason_daemon::task_budget;
use mason_daemon::tracker::sync_items;
use serde_json::json;

#[test]
fn a_session_that_crosses_the_limit_is_stopped_and_the_task_waits_on_the_card() {
    // The develop turn says one message (the fake reports 77 fresh tokens for it), then waits
    // far longer than the test: only the stop ends it. The explore session used 154 before.
    let develop = json!([
        {"say": "first"},
        {"say": "second"},
        {"sh": "sleep 600"},
        {"sh": TASK_SCRIPT_COMMIT},
        {"call": {"tool": "submit_change", "args": {"summary": "never", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": [develop]}}),
    );
    let d = s.start_with(|c| {
        c.task_budget = TaskBudgetCfg {
            max_sessions: 0,
            max_fresh_tokens: 200,
            max_total_tokens: 0,
        }
    });
    let t = file_task(&d, "Over in one session");
    wait_state(&d, t, State::NeedsAttention, 120);
    let task = d.world().unwrap().tasks.get(&t).unwrap().clone();
    let (card, _) = mason_daemon::attention::card_of(&d, &task).unwrap();
    assert_eq!(card.key, task_budget::KEY);
    // The explore session and the stopped develop session are both recorded.
    let rows = d.store.usage_runs_of_task(t.0).unwrap();
    assert!(rows.iter().any(|r| r.step == "develop"), "{rows:?}");
    let v = task_budget::view(&d, t);
    // What the stopped session had reported when it was recorded: the guard saw more live than
    // the record keeps, so the figure is not compared with the limit.
    assert!(v["fresh_tokens"].as_u64().unwrap() > 0, "{v}");
    assert_eq!(v["held"], true);
    // Stopped, not failed: no failure was charged.
    let failures = d
        .store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter(|e| matches!(&e.event.kind, EventKind::StepFailed { task, .. } if *task == t))
        .count();
    assert_eq!(failures, 0, "the stop was charged as a failure");
}

#[test]
fn a_refine_session_counts_toward_the_task_budget() {
    let brief = json!([
        {"say": "reading"},
        {"call": {"tool": "submit_brief", "args": {
            "verdict": "needs_owner", "why": "unclear",
            "questions_for_owner": ["Which?"], "questions_for_reporter": ["Where?"]}}}
    ]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"refine": [brief], "explore": [explore_turn()]}}),
    );
    s.write_project(
        "scratch",
        "true",
        "[tracker]\nkind = \"github\"\napi = \"http://127.0.0.1:1\"\nrepo = \"o/r\"\ntoken = \"env:MASON_NO_SUCH_TOKEN\"\ninterval_s = 3600\nimport_as = \"proposed\"\n",
    );
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let item = Item {
        id: "I_1".into(),
        number: 1,
        title: "Issue".into(),
        body: "vague".into(),
        priority: "normal".into(),
        labels: vec!["mason".into()],
        author: "stranger".into(),
        open: true,
        created_ms: 1_001,
        ..Default::default()
    };
    sync_items(&d, pid, "mason", &[item]);
    let row = d
        .store
        .tracker_items("scratch")
        .unwrap()
        .into_iter()
        .find(|r| r.number == 1)
        .unwrap();
    let t = TaskId(row.task);
    assert_eq!(d.store.usage_runs_of_task(t.0).unwrap().len(), 0);
    mason_daemon::refine::run_auto(&d, t, mason_daemon::daemon::now_ms()).unwrap();
    let rows = d.store.usage_runs_of_task(t.0).unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].step, "refine");
    assert!(task_budget::view(&d, t)["fresh_tokens"].as_u64().unwrap() > 0);
}
