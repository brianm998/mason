// SPDX-License-Identifier: GPL-3.0-or-later

//! #3139: under load the test step runs the direct tests only and owes the rest as a deferred
//! `tests:list` debt; a task that owes one batches with the other untested tasks. Load is a pair
//! of numbers and the budget a pure split, so no test waits for time to pass.

use crate::support;
use mason_core::*;
use mason_daemon::affected::Budget;
use mason_daemon::config::{parse_flow, FlowCfg};
use mason_daemon::impact_brake::{
    names_of, overload, owe_deferred_why, under_load, Effective, Load, LIST_SCOPE,
};
use support::lw::*;
use support::*;

fn flow() -> FlowCfg {
    parse_flow("[flow]\nrunners_waiting = 4\ntasks_waiting = 10\n")
        .unwrap()
        .unwrap()
}

fn extras() -> Vec<(String, String, u8)> {
    ["it::a", "it::b", "it::c"]
        .iter()
        .map(|n| ("bin".to_string(), n.to_string(), 1))
        .collect()
}

#[test]
fn an_overloaded_test_step_runs_only_direct_tests() {
    // A budget generous enough for every pick, as a scalar `impact_budget` would give.
    let eff = Effective {
        limit: Some(std::time::Duration::from_secs(600)),
        ..Default::default()
    };
    let split = |e: &Effective| {
        let b = Budget {
            limit_ms: e.limit.unwrap().as_millis() as u64,
            ..Default::default()
        };
        b.split(extras())
    };
    // Quiet: every pick runs.
    let (e, why) = under_load(
        eff.clone(),
        &flow(),
        &Load {
            runners_waiting: 3,
            tasks_waiting: 9,
        },
    );
    assert!(why.is_none());
    assert_eq!(split(&e).0.len(), 3);
    // Over the runner level: none of the indirect picks runs, whatever they cost.
    let (e, why) = under_load(
        eff.clone(),
        &flow(),
        &Load {
            runners_waiting: 4,
            tasks_waiting: 0,
        },
    );
    assert!(why.unwrap().contains("wait for runners"));
    assert!(e.owed);
    let (run, wait) = split(&e);
    assert!(run.is_empty() && wait.len() == 3);
    // Over the task level does the same; level 0 is off.
    assert!(overload(
        &flow(),
        &Load {
            runners_waiting: 0,
            tasks_waiting: 10
        }
    )
    .is_some());
    assert!(overload(
        &FlowCfg::default(),
        &Load {
            runners_waiting: 99,
            tasks_waiting: 99
        }
    )
    .is_none());
    // The brake that runs every pick is not overridden.
    let braked = Effective {
        braked: Some("no backstop".into()),
        ..Default::default()
    };
    let (e, why) = under_load(
        braked,
        &flow(),
        &Load {
            runners_waiting: 9,
            tasks_waiting: 99,
        },
    );
    assert!(why.is_none() && e.limit.is_none());
}

#[test]
fn the_deferred_tests_are_recorded_as_an_owed_list() {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start_with(|_| {});
    let names = vec!["it::a".to_string(), "it::b".to_string()];
    let id = owe_deferred_why(
        &d,
        "scratch",
        7,
        &names,
        None,
        Some("5 requests wait for runners, level 4"),
        5,
    )
    .unwrap();
    let open = d.store.debts(Some(7), true).unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, id);
    assert!(open[0].scope.starts_with(LIST_SCOPE) && open[0].deferred);
    assert!(
        open[0].reason.contains("pipeline load"),
        "{}",
        open[0].reason
    );
    assert_eq!(names_of(&d, 7), names);
}

#[test]
fn a_deferred_task_batches_with_other_untested_tasks() {
    let w = world_collecting_tested("window = \"20m\"\nmax_size = 5\n");
    let other = file_task_as(&w.d, "later", "x", true, TrustSource::Owner, false);
    let defer = |w: &W, t: TaskId| {
        let names = vec![format!("it::t{}", t.0)];
        owe_deferred_why(&w.d, "scratch", t.0, &names, None, Some("load"), 0).unwrap();
    };
    let a = w.task_with("first", &[("a/one.txt", "1")], |w, t| defer(w, t));
    let b = w.task_with("second", &[("b/two.txt", "2")], |w, t| defer(w, t));
    let c = w.task("third", &[("c/three.txt", "3")]);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    wait_for("all tasks to queue behind the moving task", 60, || {
        w.d.landing().queued(pid).len() == 3
    });
    w.d.emit(EventKind::Canceled {
        task: other,
        delete_branch: true,
    })
    .unwrap();
    for t in [a, b, c] {
        wait_state(&w.d, t, State::Landed, 300);
    }
    let sets: Vec<Vec<String>> =
        w.d.store
            .batches(Some("scratch"), 50)
            .unwrap()
            .into_iter()
            .map(|b| b.tasks.split(',').map(str::to_string).collect())
            .collect();
    let together = |x: TaskId, y: TaskId| {
        let (x, y) = (x.0.to_string(), y.0.to_string());
        sets.iter().any(|s| s.contains(&x) && s.contains(&y))
    };
    assert!(together(a, b), "{sets:?}");
    assert!(!together(a, c) && !together(b, c), "{sets:?}");
}
