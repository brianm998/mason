// SPDX-License-Identifier: GPL-3.0-or-later

//! #3026: the stacking window is rebuilt from the stored batch history, so a daemon restart
//! after a run of reds does not reset it to its start of 2.
//!
//! #4461: a stacked batch whose parent's commits are still there is reopened in place after a
//! restart and attaches to its running suites. Suite runs are counted; nothing is timed.

use crate::support;
#[cfg(unix)]
use mason_core::TaskId;
use mason_daemon::views::Ctx;
use mason_daemon::Daemon;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(unix)]
use std::time::Duration;
use support::lw::*;
#[cfg(unix)]
use support::orphans::blocking_loop;
#[cfg(unix)]
use support::*;

const TOML: &str = "window = \"1s\"\nmax_size = 4\nspeculate = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// Record `n` finished batches, the first `red` of them red in round 1, the rest landed clean.
fn record(d: &Arc<Daemon>, red: usize, n: usize) {
    for i in 0..n {
        let id = d
            .store
            .add_batch("scratch", &format!("{}", i + 1), 1)
            .unwrap();
        if i < red {
            d.store.set_batch_went_red(id).unwrap();
        }
        d.store
            .set_batch(id, "landed", "", "", "", "", true, 2)
            .unwrap();
    }
}

fn mode_line(d: &Arc<Daemon>) -> String {
    let w = d.world().unwrap();
    Ctx::new(d, &w).landing("scratch").modes.join("; ")
}

#[test]
fn the_window_after_reds_survives_a_restart() {
    let w = world(TOML, &[]);
    let line = mode_line(&w.d);
    assert!(
        line.contains("stacking window 2 of 4"),
        "no history: {line}"
    );
    let W { s, d } = w;
    // Two reds in a row halve the window from 2 to 1 and keep it there.
    record(&d, 3, 3);
    drop(d);
    let d = s.start_with(|_| {});
    let line = mode_line(&d);
    assert!(line.contains("stacking window 1 of 4"), "{line}");
}

#[cfg(unix)]
const STACKED: &str = "window = \"0s\"\nmax_size = 1\nspeculate = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

#[cfg(unix)]
/// Two batches, the second stacked on the first, both inside a suite run that blocks until
/// `release` exists. Every start of the suite writes a line to `runs`.
pub(crate) struct Stacked {
    pub w: W,
    pub release: PathBuf,
    pub runs: PathBuf,
    pub tasks: [TaskId; 2],
    pub batches: [u64; 2],
}

#[cfg(unix)]
pub(crate) fn run_count(runs: &std::path::Path) -> usize {
    std::fs::read_to_string(runs).map_or(0, |t| t.lines().count())
}

#[cfg(unix)]
pub(crate) fn stacked() -> Stacked {
    let w = world(STACKED, &[]);
    let release = w.s.root.path().join("release");
    let runs = w.s.root.path().join("suite-runs");
    let script = format!(
        "#!/bin/sh\necho run >> '{}'\n{wait}\necho 1..1\necho 'ok 1 - integration'\n",
        runs.display(),
        wait = blocking_loop(w.s.root.path(), &release, std::process::id(), "0.1"),
    );
    w.s.push_files(&[("checks.sh", &script)], "blocking suite");
    let first = w.task("first", &[("x/one.txt", "1")]);
    wait_for("the first batch to run its suite", 90, || {
        run_count(&runs) == 1
    });
    let second = w.task("second", &[("x/two.txt", "2")]);
    wait_for("the second batch to run its suite", 90, || {
        run_count(&runs) == 2
    });
    let rows = w.d.store.batches(Some("scratch"), 5).unwrap();
    let batch = |t: TaskId| rows.iter().find(|b| b.tasks == t.0.to_string()).unwrap().id;
    let batches = [batch(first), batch(second)];
    let record = w.d.store.batch_resume(batches[1]).unwrap().unwrap();
    assert!(record.heads.starts_with("stacked#"), "{}", record.heads);
    Stacked {
        w,
        release,
        runs,
        tasks: [first, second],
        batches,
    }
}

#[cfg(unix)]
/// Stop the daemon as a takeover does: its step hosts run on.
pub(crate) fn stop(d: Arc<Daemon>) {
    d.shut_down();
    let threads = d.thread_probe();
    wait_for("the daemon's batches to let go", 60, || {
        d.jobs_running() == 0 && !threads().iter().any(|n| n.starts_with("batch-"))
    });
    drop(d);
}

#[cfg(unix)]
pub(crate) fn restart(s: &Scratch) -> Arc<Daemon> {
    s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.landing_window_always = true;
    })
}

#[cfg(unix)]
/// The restarted daemon has taken the batch up again: the step the old one left open ended as
/// interrupted (the batch's note is rewritten as it goes, so it is not what to wait on).
pub(crate) fn reopened(d: &Arc<Daemon>, batch: u64) -> bool {
    let steps = d.store.batch_steps(batch).unwrap();
    steps.iter().any(|s| s.outcome == "interrupted")
}

#[cfg(unix)]
fn note(d: &Arc<Daemon>, batch: u64) -> String {
    d.store.batch(batch).unwrap().unwrap().note
}

#[cfg(unix)]
/// Restart with both suites running, after `tamper`, and let both land: the suite's starts and
/// the second batch's note.
fn restarted(tamper: impl FnOnce(&Stacked)) -> (usize, String) {
    let st = stacked();
    tamper(&st);
    let Stacked {
        w: W { s, d },
        release,
        runs,
        tasks,
        batches,
    } = st;
    // The stacked batch's run lets go of its host last, after the batch ahead has ended on the
    // stopping daemon: its watcher must not take that for a lost stack and stop the suite.
    d.crash
        .arm_detach_hold(&format!("b{}-", batches[1]), Duration::from_secs(3));
    stop(d);
    let d = restart(&s);
    wait_for("the second batch to be reopened", 90, || {
        reopened(&d, batches[1])
    });
    std::fs::write(&release, "").unwrap();
    let w = W { s, d };
    wait_for("both to land", 180, || tasks.iter().all(|t| w.landed(*t)));
    (run_count(&runs), note(&w.d, batches[1]))
}

#[cfg(unix)]
#[test]
fn a_stacked_batch_whose_parent_is_still_there_reopens_in_place_and_keeps_its_run() {
    let (runs, note) = restarted(|_| {});
    assert_eq!(runs, 2, "a suite was started again: {note}");
    assert!(!note.contains("assembled again"), "{note}");
}

#[cfg(unix)]
#[test]
fn a_stacked_batch_whose_parent_is_another_commit_is_assembled_again() {
    let (runs, note) = restarted(|st| {
        let r = st.w.d.store.batch_resume(st.batches[1]).unwrap().unwrap();
        // Not the commit the batch ahead verifies.
        st.w.d
            .store
            .put_batch_resume(st.batches[1], "scratch", &r.heads, "0000000", r.slot, 1)
            .unwrap();
    });
    assert!(runs > 2, "{runs}: {note}");
    assert!(
        note.contains("the tree of the batch it was stacked on is gone"),
        "{note}"
    );
}
