// SPDX-License-Identifier: GPL-3.0-or-later

//! Agents' failed tool calls (task 2273): three tasks that hit the same `gh auth` failure make
//! one `tool_error` proposal in MASON's own project naming the signature and the three tasks;
//! a failing test run in a fourth task, normal work, makes none. The nightly review's facts
//! carry the week's top signatures.

use mason_core::*;
use mason_daemon::daemon::now_ms;
use mason_daemon::{introspect, toolerrors};
use support::lw::*;

use crate::support;

const LANDING: &str = "mode = \"direct\"\nwindow = \"0s\"\n";
/// The project is MASON's own, so the finding is filed in it.
const OWN: &str = "[self]\nholds = \"review\"\nmax_open = 50\nper_week = 50\nmax_steps = 500\n";
const GH: &str = "To get started with GitHub CLI, please run:  gh auth login";

fn seed(w: &W, task: u64, tool: &str, command: &str, exit: Option<i64>, line: &str) {
    let file = w.d.task_dir(TaskId(task)).join(toolerrors::FILE);
    toolerrors::record_at(&file, 1, tool, command, exit, line, now_ms() - 60_000);
}

#[test]
fn a_tool_error_in_three_tasks_is_one_proposal_and_a_test_failure_is_none() {
    let w = world_with(LANDING, &|_| OWN.into(), &[]);
    mason_daemon::attention::pause(&w.d, "", "claims", "test", 3600).unwrap();
    for t in [9101, 9102, 9103] {
        seed(&w, t, "Bash", "gh", Some(4), GH);
    }
    // The same failure twice in one task is still one task.
    seed(&w, 9103, "Bash", "gh", Some(4), GH);
    for t in [9101, 9102, 9103, 9104] {
        seed(
            &w,
            t,
            "Bash",
            "cargo",
            Some(101),
            "test result: FAILED. 12 passed; 1 failed",
        );
    }
    let sig = mason_core::introspect::tool_signature("Bash", "gh", Some(4), GH);

    let v = introspect::cycle(&w.d);
    let rows: Vec<_> =
        w.d.store
            .findings()
            .unwrap()
            .into_iter()
            .filter(|r| r.rule == "tool_error")
            .collect();
    assert_eq!(rows.len(), 1, "{v}");
    assert_eq!(rows[0].subject, sig);
    assert_eq!(rows[0].metric, "tool_error_tasks_per_day");
    let world = w.d.world().unwrap();
    let task = &world.tasks[&TaskId(rows[0].task)];
    assert_eq!(task.state, State::Proposed);
    assert!(task.body.contains(&sig), "{}", task.body);
    assert!(task.body.contains("#9101, #9102, #9103"), "{}", task.body);
    assert!(!task.body.contains("#9104"), "{}", task.body);
    assert!(task.body.contains("4 time(s)"), "{}", task.body);

    // The next cycle finds it open and files nothing new.
    introspect::cycle(&w.d);
    assert_eq!(
        w.d.store
            .findings()
            .unwrap()
            .iter()
            .filter(|r| r.rule == "tool_error")
            .count(),
        1
    );

    // The review's facts: the gh failure is on top, the test failure is not there.
    let facts = toolerrors::facts(&w.d, now_ms());
    let top = facts["top"].as_array().unwrap();
    assert_eq!(top.len(), 1, "{facts}");
    assert_eq!(top[0]["signature"], sig.as_str());
    assert_eq!(top[0]["count"], 4);
}
