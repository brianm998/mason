// SPDX-License-Identifier: GPL-3.0-or-later

//! s509: a batch whose every task had its testing skipped is built by the floor and then runs the
//! suites' fast unit tier (`fast_command`). On 2026-11-16 two tasks each added the same line to a
//! list in a test; each was green alone, the merge kept both, and the batch was only rebuilt.
//!
//! Real git, real suites, the real coordinator. Nothing here asserts a duration.

use mason_core::*;
use crate::support::lw::*;
use crate::support::*;

fn skip_testing(w: &W, t: TaskId) {
    w.d.store
        .add_debt(
            t.0,
            "scratch",
            "step:test",
            "owner skipped",
            "brian",
            false,
            0,
        )
        .unwrap();
}

#[test]
fn a_skipped_batch_whose_merge_breaks_a_unit_test_is_parked_naming_that_test() {
    // Each change is fine alone; together (`joint.a` and `joint.b`) the fast tier is red.
    // The batch forms when the second task is admitted (max_size), never on the timer.
    let w = world_built_fast("window = \"20m\"\nmax_size = 2\n", &[], true);
    let left = w.task_with("left", &[("x/joint.a", "1")], skip_testing);
    let right = w.task_with("right", &[("x/joint.b", "1")], skip_testing);
    wait_for("both to go back", 120, || {
        w.sent_back(left).is_some() && w.sent_back(right).is_some()
    });
    let why = w.sent_back(left).unwrap();
    assert!(
        why.contains("matrix_events"),
        "reason: {why}\nright's reason: {:?}\nfast tier output:\n{}",
        w.sent_back(right),
        w.fast_tier_logs()
    );
    assert!(!w.on_main("x/joint.a") && !w.on_main("x/joint.b"));
}

#[test]
fn a_skipped_batch_whose_unit_tests_pass_lands_and_a_batch_with_testing_does_not_run_the_tier() {
    // The batch forms when the task is admitted (max_size), never on the timer.
    let w = world_built_fast("window = \"20m\"\nmax_size = 1\n", &[], true);
    let t = w.task_with("fine", &[("x/ok.txt", "1")], skip_testing);
    wait_for("it to land", 120, || w.landed(t));
    // The push is read back through the origin: look until it shows, not once.
    wait_for("its file on main", 120, || w.on_main("x/ok.txt"));
    assert!(w.on_main("x/ok.txt"));
    // The push happens inside the batch; its worktree teardown comes after. Let it finish before
    // anything here touches the repo (paying a debt adds a worktree and races the prune).
    let pid = w.d.project_id_by_name("scratch").unwrap();
    wait_for("the first batch to finish", 120, || {
        w.d.landing().running_batches(pid) == 0
    });
    // The daemon's idle debt pass pays this task's `step:test` debt about a minute after start,
    // in this repo, while the next task is made. Order it: pay it here, now, then check it is closed.
    let mut paid: Vec<String> = Vec::new();
    for d in w.d.store.debts(Some(t.0), true).unwrap() {
        if d.scope == "step:test" {
            // "already paid" (the daemon got there first) is fine; the check below decides.
            let r = mason_daemon::suites::pay(&w.d, d.id);
            paid.push(format!("debt {}: {:?}", d.id, r.map(|_| ())));
        }
    }
    let open = w.d.store.debts(Some(t.0), true).unwrap();
    assert!(
        open.iter().all(|d| d.scope != "step:test"),
        "{open:?} paid: {paid:?}"
    );
    // Not skipped: only the floor runs, so the tier's red does not stop it.
    let u = w.task("tested", &[("x/red.fast", "1")]);
    wait_for("the tested task to land", 120, || w.landed(u));
    wait_for("its file on main", 120, || w.on_main("x/red.fast"));
    assert!(w.on_main("x/red.fast"));
}

/// What one look at a landing wait found: both landed, either was sent back (it never lands
/// now, so the wait ends), or neither yet.
fn landing_poll(w: &W, tasks: &[TaskId]) -> Poll {
    if tasks.iter().all(|t| w.landed(*t)) {
        return Poll::Done;
    }
    for t in tasks {
        if let Some(why) = w.sent_back(*t) {
            return Poll::Never(format!("task {t} was sent back: {why}"));
        }
    }
    Poll::Pending
}

/// Every batch the world has run, with its phase, note and steps: what a wait that gave up says.
fn batch_report(w: &W) -> String {
    let mut out = String::new();
    for b in w.d.store.batches(None, 20).unwrap_or_default() {
        out.push_str(&format!(
            "batch {}: phase {} tasks [{}] landed [{}] parked [{}] round {} note {:?}\n",
            b.id, b.phase, b.tasks, b.landed, b.parked, b.round, b.note
        ));
        for st in w.d.store.batch_steps(b.id).unwrap_or_default() {
            out.push_str(&format!(
                "  step {} round {} outcome {:?} open {}\n",
                st.step,
                st.round,
                st.outcome,
                st.left_at.is_none()
            ));
        }
    }
    out
}

fn immune(w: &W, t: TaskId) {
    mason_daemon::suites::skip(
        &w.d,
        t,
        mason_daemon::suites::ALL_TESTS,
        "fast track",
        "brian",
        false,
    )
    .unwrap();
}

#[test]
fn an_immune_batch_runs_no_test_tier_and_lands_what_the_fast_tier_would_have_parked() {
    // The same pair as above, red together in the fast tier; both made immune to testing (a
    // fast track whose testing happens later), so no tier runs and the floor's build lands them.
    // One task per batch (max_size = 1): a batch of two waited for a second admission that the
    // first batch's landing never matched, and the second task then sat out the 20 m window.
    // The second batch is built on the first's push, so it still holds the whole pair. The
    // ceiling is 300 s: landing needs seconds; the wait ends at once if either task is sent back.
    let w = world_built_fast("window = \"20m\"\nmax_size = 1\n", &[], true);
    let left = w.task_with("left", &[("x/joint.a", "1")], immune);
    let right = w.task_with("right", &[("x/joint.b", "1")], immune);
    let r = try_wait("both to land", 300, 50, || landing_poll(&w, &[left, right]));
    assert!(
        r.is_ok(),
        "{}\n{}\n{}\n{}\n{}",
        r.unwrap_err(),
        describe_task(&w.d, left),
        describe_task(&w.d, right),
        batch_report(&w),
        w.fast_tier_logs()
    );
    assert!(w.on_main("x/joint.a") && w.on_main("x/joint.b"));
    // The full run is still owed.
    for t in [left, right] {
        let debts = w.d.store.debts(Some(t.0), false).unwrap();
        assert!(debts.iter().any(|x| x.scope == "tests:all"), "{debts:?}");
    }
}

#[test]
fn a_parked_batch_ends_the_wait_at_once() {
    // Testing skipped (not immune): the second batch, built on the first's push, holds the pair
    // and the fast tier is red, so it is sent back. The wait must say so instead of sitting out
    // its ceiling.
    let w = world_built_fast("window = \"20m\"\nmax_size = 1\n", &[], true);
    let left = w.task_with("left", &[("x/joint.a", "1")], skip_testing);
    let right = w.task_with("right", &[("x/joint.b", "1")], skip_testing);
    let r = try_wait("both to land", 300, 50, || landing_poll(&w, &[left, right]));
    let err = r.expect_err("a parked batch does not land");
    assert!(err.contains("gave up waiting"), "{err}");
    assert!(!err.contains("timed out"), "{err}");
}
