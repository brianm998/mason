// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! s1780, decision 1770: a test step's base check runs only what really failed, exit scripts by id
//! and never as the runner's whole selection, one run for each (project, base, command), and a
//! run that is over its task's step is ended. No timing assertions: waits end on events.

use crate::support;
use mason_core::*;
use mason_daemon::basecheck::{
    base_plan, note_out_of_time, ran_out_of_time, run_key, BasePlan, BaseRuns,
};
use serde_json::json;
use std::time::Duration;
use support::*;

const RUNNER: &str = "bash scripts/run-changed-exit-scripts.sh";

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn an_exit_scripts_red_made_only_of_not_run_results_starts_no_base_run() {
    let red = names(&[
        "s1692 (not run: out of time; run the check again to continue)",
        "s12 (not run: out of time)",
        "NOT RUN s40 (over 9 s)",
    ]);
    let BasePlan::Skip(why) = base_plan(RUNNER, None, false, &red) else {
        panic!("a base run was planned for results that did not run");
    };
    assert!(why.contains("did not run"), "{why}");
}

#[test]
fn two_real_failures_beside_not_run_ones_run_at_the_base_by_id() {
    let red = names(&[
        "s1692 (not run: out of time; run the check again to continue)",
        "s12",
        "s40",
        "NOT RUN s7 (over 9 s)",
    ]);
    let plan = base_plan(RUNNER, None, false, &red);
    let BasePlan::Run { cmd, tests } = plan else {
        panic!("{plan:?}");
    };
    assert_eq!(
        cmd,
        format!("MASON_EXIT_ONLY='scripts/exit/s12.sh scripts/exit/s40.sh' {RUNNER}")
    );
    assert_eq!(tests, names(&["s12", "s40"]));
    // The step's own list is replaced, not added to, and a filter is not used for the runner.
    let own = format!("MASON_EXIT_ONLY='scripts/exit/s1.sh scripts/exit/s2.sh' {RUNNER}");
    let BasePlan::Run { cmd, .. } = base_plan(&own, Some("cargo"), false, &names(&["s12"])) else {
        panic!("no run planned");
    };
    assert_eq!(
        cmd,
        format!("MASON_EXIT_ONLY='scripts/exit/s12.sh' {RUNNER}")
    );
}

#[test]
fn a_failing_name_that_is_no_script_id_never_runs_the_whole_selection_at_the_base() {
    let BasePlan::Skip(why) = base_plan(RUNNER, None, false, &names(&["select-exit-scripts"]))
    else {
        panic!("the runner would run its whole selection");
    };
    assert!(why.contains("whole selection"), "{why}");
    // Another command keeps the step's own rerun: whole without a filter, narrowed with one.
    let BasePlan::Run { cmd, .. } = base_plan("sh t.sh", None, false, &names(&["a"])) else {
        panic!("no run planned");
    };
    assert_eq!(cmd, "sh t.sh");
    let BasePlan::Run { cmd, .. } =
        base_plan("cargo test", Some("cargo"), false, &names(&["a::b"]))
    else {
        panic!("no run planned");
    };
    assert_eq!(cmd, "cargo test -- --exact 'a::b'");
}

#[test]
fn different_keys_do_not_wait_on_each_other_and_the_same_key_shares_one_run() {
    let runs = BaseRuns::new();
    let a = run_key("p", "base1", "cmd:1");
    let b = run_key("p", "base1", "cmd:2");
    let a_other_base = run_key("p", "base2", "cmd:1");
    let (la, lb, lc) = (
        runs.lock_for(&a),
        runs.lock_for(&b),
        runs.lock_for(&a_other_base),
    );
    let ga = la.take_with(1, "`x` at base1", || 0, |_| true, || {});
    // Other keys are taken at once while the first is held: no wait is announced.
    let gb = lb.take_with(2, "`y` at base1", || 0, |_| panic!("waited"), || {});
    let gc = lc.take_with(3, "`x` at base2", || 0, |_| panic!("waited"), || {});
    assert_eq!(runs.holders().len(), 3);
    // The same key is the same lock, and a second task waits for it, told who holds it.
    let same = runs.lock_for(&a);
    assert!(std::sync::Arc::ptr_eq(&la, &same));
    let text = std::cell::RefCell::new(String::new());
    let got = same.take_with_alive(
        4,
        "`x` at base1",
        || 0,
        |t| {
            *text.borrow_mut() = t;
            true
        },
        || {},
        &|| false,
        Duration::ZERO,
    );
    assert!(
        got.is_none(),
        "a task that left testing does not take the run"
    );
    assert!(
        text.borrow().contains("#1 is running `x` at base1"),
        "{}",
        text.borrow()
    );
    drop((ga, gb, gc));
    assert!(runs.holders().is_empty());
}

#[test]
fn a_task_that_waited_takes_over_when_the_holder_is_done() {
    let runs = BaseRuns::new();
    let k = run_key("p", "base1", "cmd:1");
    let l = runs.lock_for(&k);
    let first = l.take_with(1, "`x`", || 0, |_| true, || {});
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|s| {
        let waiter = s.spawn(|| {
            let lock = runs.lock_for(&k);
            let g = lock.take_with_alive(
                2,
                "`x`",
                || 0,
                |_| {
                    tx.send(()).unwrap();
                    true
                },
                || {},
                &|| true,
                Duration::from_millis(5),
            );
            g.is_some()
        });
        rx.recv().unwrap();
        drop(first);
        assert!(
            waiter.join().unwrap(),
            "the waiter took the run once it was free"
        );
    });
}

#[test]
fn an_out_of_time_run_is_remembered_for_its_key_only() {
    let k = run_key("p", "base-oot", "cmd:slow");
    assert!(!ran_out_of_time(&k));
    note_out_of_time(&k);
    assert!(ran_out_of_time(&k));
    // Another command, or the base moving on, is a new key and tried.
    assert!(!ran_out_of_time(&run_key("p", "base-oot", "cmd:other")));
    assert!(!ran_out_of_time(&run_key("p", "base-oot2", "cmd:slow")));
}

fn alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn a_base_run_is_ended_when_its_task_is_canceled() {
    // The test fails on the branch, twice, and at the base it starts a long sleep and says where.
    let s = Scratch::new(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": [develop_turn()]}}),
    );
    let pid_file = s.root.path().join("base.pid");
    let script = s.root.path().join("t.sh");
    std::fs::write(
        &script,
        format!(
            "case \"$PWD\" in *base-r*) echo $$ > '{}'; exec sleep 300;; esac\n\
             echo 'test a ... FAILED'\nexit 1\n",
            pid_file.display()
        ),
    )
    .unwrap();
    s.write_project(
        "scratch",
        &format!("sh {}", script.display()),
        "test_reruns = 1",
    );
    let d = s.start();
    let t = file_task(&d, "Red at the base, then canceled");
    wait_for("the base run to start", 180, || pid_file.exists());
    let pid: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(alive(pid), "the base run is going");
    d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
    wait_for("the base run to be ended with its task", 180, || {
        !alive(pid)
    });
}
