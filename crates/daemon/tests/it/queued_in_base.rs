// SPDX-License-Identifier: GPL-3.0-or-later

//! #3176: a queued task whose head is already on the base (the owner merged it by hand) is
//! marked landed without a batch, even while landing is paused; a member of a running batch is
//! left to its batch; a task whose head is not on the base stays queued. The sweep is called
//! directly, so nothing here waits on a clock.

use crate::support::lw::*;
use crate::support::*;
use mason_core::*;

const IDLE_TOML: &str =
    "window = \"600s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";
const BATCH_TOML: &str =
    "window = \"3s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

fn pid_of(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn queued(w: &W) -> Vec<TaskId> {
    w.d.landing().queued(pid_of(w))
}

/// What the owner does by hand: put the task's branch on the base.
fn merge_by_hand(w: &W, t: TaskId) {
    let br = format!("mason/scratch/t{}", t.0);
    retry_git(&w.s.repo, &["push", "-q", "origin", &format!("{br}:main")]);
}

fn sweep(w: &W) -> usize {
    mason_daemon::landing::mark_queued_in_base(&w.d, pid_of(w), true)
}

#[test]
fn a_queued_task_whose_head_is_on_the_base_is_marked_landed_without_a_batch() {
    let w = world(IDLE_TOML, &[]);
    let t = w.task("one", &[("x/one.txt", "1")]);
    wait_for("it to wait", 60, || queued(&w) == vec![t]);
    merge_by_hand(&w, t);
    // The coordinator's own pass may get there first; either way it counts once.
    sweep(&w);
    wait_for("it to be landed", 60, || w.landed(t));
    assert!(w.d.store.batches(Some("scratch"), 10).unwrap().is_empty());
    assert!(queued(&w).is_empty());
    assert_eq!(w.d.landing().in_base_marked(pid_of(&w)), 1);
}

#[test]
fn a_member_of_a_running_batch_is_left_to_its_batch() {
    let gate_dir = tempfile::tempdir().unwrap().keep();
    let gate = gate_dir.join("gate");
    let checks = CHECKS.replacen(
        "echo \"1..1\"\n",
        &format!(
            "[ \"$n\" = integration ] && while [ ! -f {} ] && kill -0 {owner} 2>/dev/null; do sleep 0.2; done\necho \"1..1\"\n",
            gate.display(), owner = std::process::id()
        ),
        1,
    );
    let w = world(BATCH_TOML, &[("checks.sh", &checks)]);
    let t = w.task("one", &[("x/one.txt", "1")]);
    wait_for("its batch to be verifying", 90, || {
        w.d.store
            .batches(Some("scratch"), 5)
            .unwrap()
            .iter()
            .any(|b| b.finished_at.is_none() && b.phase == "verifying")
    });
    merge_by_hand(&w, t);
    assert_eq!(sweep(&w), 0, "the batch owns it");
    assert_eq!(w.d.landing().in_base_marked(pid_of(&w)), 0);
    assert_eq!(state_of(&w.d, t), State::Landing);
    std::fs::write(&gate, "").unwrap();
}

#[test]
fn a_task_whose_head_is_not_on_the_base_stays_queued() {
    let w = world(IDLE_TOML, &[]);
    let a = w.task("one", &[("x/one.txt", "1")]);
    let b = w.task("two", &[("x/two.txt", "2")]);
    wait_for("both to wait", 60, || queued(&w).len() == 2);
    merge_by_hand(&w, b);
    sweep(&w);
    wait_for("the merged one to land", 60, || w.landed(b));
    assert!(!w.landed(a));
    assert_eq!(queued(&w), vec![a]);
}

#[test]
fn a_paused_landing_still_marks_in_base_tasks_landed() {
    let w = world(IDLE_TOML, &[]);
    let t = w.task("one", &[("x/one.txt", "1")]);
    wait_for("it to wait", 60, || queued(&w) == vec![t]);
    mason_daemon::attention::pause(&w.d, "scratch", "landing", "owner", 3600).unwrap();
    merge_by_hand(&w, t);
    // The coordinator's own pass may get there first; either way it counts once.
    sweep(&w);
    wait_for("it to be landed", 60, || w.landed(t));
}
