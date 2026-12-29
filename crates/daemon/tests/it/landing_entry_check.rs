// SPDX-License-Identifier: GPL-3.0-or-later

//! #4454 (decision 4203): a task whose test step was skipped passes an entry check of its own
//! before a batch takes it. Real git, real suites, the real coordinator; no timing is asserted.

use crate::support;
use mason_core::*;
use mason_daemon::entry_check::{counted_passes, SKIPPED, WAITS};
use mason_daemon::suites::LAND_NOW_RUNNING;
use std::path::{Path, PathBuf};
use support::lw::*;
use support::*;

const ONE: &str =
    "window = \"1s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
const TWO: &str =
    "window = \"1s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";

struct Probe {
    _dir: tempfile::TempDir,
    log: PathBuf,
    hold: PathBuf,
    /// While this is there, the held task's `alpha` waits.
    gate: PathBuf,
}

fn probe() -> Probe {
    let dir = tempfile::tempdir().unwrap();
    Probe {
        log: dir.path().join("calls"),
        hold: dir.path().join("hold"),
        gate: dir.path().join("gate"),
        _dir: dir,
    }
}

fn lines(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

/// The `alpha` runs made in an entry check's checkout.
fn entry_runs(log: &Path) -> usize {
    lines(log)
        .iter()
        .filter(|l| l.starts_with("alpha-in scratch-entry"))
        .count()
}

fn skip(w: &W, t: TaskId) {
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

fn batched(w: &W, t: TaskId) -> bool {
    let id = t.0.to_string();
    w.d.store
        .batches(Some("scratch"), 50)
        .unwrap()
        .iter()
        .any(|b| b.tasks.split(',').any(|x| x == id))
}

fn message_of(w: &W, t: TaskId) -> String {
    w.d.progress_of_task(t)
        .into_iter()
        .map(|p| p.message)
        .collect::<Vec<_>>()
        .join("|")
}

/// A skipped task whose `alpha` waits while the probe's gate file is there.
fn held_task(w: &W, p: &Probe) -> TaskId {
    std::fs::write(&p.gate, "").unwrap();
    let alpha = format!(
        "#!/bin/sh\necho held >> '{log}'\nwhile [ -f '{gate}' ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done\nexec sh checks.sh alpha\n",
        log = p.log.display(),
        gate = p.gate.display(),
        owner = std::process::id()
    );
    let t = w.task_with("held", &[("alpha.sh", &alpha)], skip);
    wait_for("its entry check to be running", 180, || {
        lines(&p.log).iter().any(|l| l == "held")
    });
    t
}

#[test]
fn a_skipped_task_with_a_red_own_test_goes_back_alone_and_the_batch_lands() {
    let p = probe();
    let w = world_minimum(TWO, &p.log, &p.hold);
    let bad = w.task_with("bad", &[("x/bad.rs", "#[test]\nfn adds_bad() {}\n")], skip);
    let good = w.task_with(
        "good",
        &[("x/good.rs", "#[test]\nfn adds_fine() {}\n")],
        skip,
    );
    wait_for("the failing one to go back", 180, || {
        w.sent_back(bad).is_some()
    });
    wait_for("the other to land", 180, || w.landed(good));
    let why = w.sent_back(bad).unwrap();
    assert!(
        why.contains("entry check") && why.contains("adds_bad"),
        "{why}"
    );
    assert!(!batched(&w, bad), "it was never in a batch");
    assert!(w.sent_back(good).is_none(), "{:?}", w.sent_back(good));
    assert!(!w.on_main("x/bad.rs"));
}

#[test]
fn a_skipped_task_that_passes_joins_the_next_batch_and_its_passes_count() {
    let p = probe();
    let w = world_minimum(ONE, &p.log, &p.hold);
    let t = w.task_with(
        "good",
        &[("x/good.rs", "#[test]\nfn adds_fine() {}\n")],
        skip,
    );
    wait_for("it to land", 180, || w.landed(t));
    assert!(entry_runs(&p.log) >= 1, "{:?}", lines(&p.log));
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let passes = counted_passes(&w.d, pid, t, "alpha");
    assert!(passes.contains("alpha"), "{passes:?}");
}

#[test]
fn a_tested_task_is_not_checked_again() {
    let p = probe();
    let w = world_minimum(ONE, &p.log, &p.hold);
    let t = w.task("tested", &[("a/ok.txt", "1")]);
    wait_for("it to land", 180, || w.landed(t));
    assert_eq!(entry_runs(&p.log), 0, "{:?}", lines(&p.log));
}

#[test]
fn land_now_skips_the_entry_check_and_records_it() {
    let p = probe();
    let w = world_minimum(ONE, &p.log, &p.hold);
    let t = w.task_with(
        "urgent",
        &[("x/good.rs", "#[test]\nfn adds_fine() {}\n")],
        |w, t| {
            skip(w, t);
            w.d.store
                .set_landing_flag(t.0, LAND_NOW_RUNNING, "brian", 0, None, None)
                .unwrap();
        },
    );
    wait_for("it to land", 180, || w.landed(t));
    assert_eq!(entry_runs(&p.log), 0, "{:?}", lines(&p.log));
    let rec = w.d.store.latest_intervention(SKIPPED, t.0).unwrap();
    assert!(rec.is_some(), "the override is recorded");
}

#[test]
fn a_skipped_task_that_conflicts_with_the_base_goes_back_alone() {
    let p = probe();
    let w = world_minimum(TWO, &p.log, &p.hold);
    let clash = w.task_with("clash", &[("shared.txt", "ours\n")], |w, t| {
        w.s.push_files(&[("shared.txt", "theirs\n")], "theirs");
        skip(w, t);
    });
    let good = w.task_with(
        "good",
        &[("x/good.rs", "#[test]\nfn adds_fine() {}\n")],
        skip,
    );
    wait_for("the clashing one to go back", 180, || {
        w.sent_back(clash).is_some()
    });
    wait_for("the other to land", 180, || w.landed(good));
    let why = w.sent_back(clash).unwrap();
    assert!(why.contains("shared.txt"), "{why}");
    assert!(!batched(&w, clash), "it was never in a batch");
}

#[test]
fn other_tasks_land_while_an_entry_check_runs() {
    let p = probe();
    let w = world_minimum(ONE, &p.log, &p.hold);
    let held = held_task(&w, &p);
    let other = w.task("tested", &[("a/ok.txt", "1")]);
    wait_for("the other to land", 180, || w.landed(other));
    assert!(!w.landed(held) && !batched(&w, held));
    std::fs::remove_file(&p.gate).unwrap();
    wait_for("the checked one to land", 180, || w.landed(held));
}

#[test]
fn the_queue_says_entry_check_while_it_runs() {
    let p = probe();
    let w = world_minimum(ONE, &p.log, &p.hold);
    let held = held_task(&w, &p);
    wait_for("the queue to say so", 60, || {
        message_of(&w, held).contains(WAITS)
            && mason_daemon::views::Ctx::new(&w.d, &w.d.world().unwrap())
                .landing("scratch")
                .items
                .iter()
                .any(|item| item.task == held.0 && item.why == WAITS)
    });
    std::fs::remove_file(&p.gate).unwrap();
    wait_for("it to land", 180, || w.landed(held));
}

#[test]
fn a_suite_skip_checks_the_tests_selected_by_the_change() {
    let w = world_built(ONE, &[]);
    let bad = w.task_with("breaks beta", &[("b/red.beta", "1")], |w, t| {
        w.d.store
            .add_debt(
                t.0,
                "scratch",
                "suite:alpha",
                "owner skipped",
                "brian",
                false,
                0,
            )
            .unwrap();
    });
    wait_for("the selected suite to send it back", 180, || {
        w.sent_back(bad).is_some() || w.landed(bad)
    });
    let why = w.sent_back(bad).unwrap();
    assert!(why.contains("entry check") && why.contains("beta"), "{why}");
    assert!(!batched(&w, bad));
}
