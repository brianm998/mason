// SPDX-License-Identifier: GPL-3.0-or-later

//! #3434: an outside-push red on a test that an open fix task already covers joins that task
//! instead of filing a second one.

use crate::support;
use mason_core::*;
use mason_daemon::outside_push::record_red;
use mason_daemon::suites::OverRun;
use serde_json::json;
use support::*;

#[test]
fn an_outside_push_red_on_a_test_with_an_open_ledger_fix_joins_it() {
    // Filed tasks stop at a question, so none ends while the test looks.
    let card = json!({
        "ask": "Should the token expire after one hour or one day?",
        "why": "The ticket does not say and the security notes are silent on it.",
        "options": [{"label": "One hour", "recommended": true}, {"label": "One day"}],
        "evidence": ["the ticket"],
        "key": "k"
    });
    let s = Scratch::new(
        "false",
        json!({"steps": {"explore": [[{"call": {"tool": "ask", "args": card}}]]}}),
    );
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let ledger_fix = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: "outside_push_join::probe fails on aaaaaaaaaa".into(),
            body: "The ledger's task.".into(),
            priority: Priority::Urgent,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap()
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(task.0),
            _ => None,
        })
        .unwrap();
    let mut r = OverRun::default();
    r.green = false;
    r.failed.insert("cargo-workspace".to_string());
    r.failing.insert(
        "cargo-workspace".to_string(),
        vec!["outside_push_join::probe".to_string()],
    );
    r.notes
        .push("cargo-workspace: test result: ok. 4 passed; 0 failed".to_string());
    let before = d.world().unwrap().tasks.len();
    let fixes = record_red(&d, pid, "scratch", "bbbbbbbbbbbbbb", &r);
    assert_eq!(fixes, vec![ledger_fix]);
    assert_eq!(d.world().unwrap().tasks.len(), before, "no second task");
    let body = d
        .world()
        .unwrap()
        .tasks
        .get(&TaskId(ledger_fix))
        .unwrap()
        .body
        .clone();
    assert!(body.contains("outside push"), "{body}");
}
