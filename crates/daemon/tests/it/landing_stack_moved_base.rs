// SPDX-License-Identifier: GPL-3.0-or-later

//! #4328: a batch stacked on the batch ahead keeps its result when that batch lands on a base
//! that moved meanwhile: it is folded with the new base, linted and built again, and owes the
//! suites, as a batch that is not stacked does. A batch ahead that lost a member still makes the
//! stacked one rebuild.
//!
//! Real git, real suites, the real coordinator; no timing is asserted.

use crate::support::lw::{self, W};
use crate::support::*;
use mason_core::*;
use mason_daemon::suites::OWED_TO_FULL_TEST;
use std::path::{Path, PathBuf};

const LANDING: &str = "window = \"1s\"\nmax_size = 1\nspeculate = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";

fn logging_checks(log: &Path) -> String {
    format!(
        "#!/bin/sh\necho \"check $1\" >> {}\nexec sh real-checks.sh \"$@\"\n",
        log.display()
    )
}

fn batch_of(w: &W, t: TaskId) -> Option<u64> {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .iter()
        .find(|b| b.tasks == t.to_string())
        .map(|b| b.id)
}

fn waiting_ahead(w: &W, batch: u64) -> bool {
    w.d.store
        .batch_steps(batch)
        .unwrap()
        .iter()
        .any(|s| s.step == "waiting_ahead" && s.left_at.is_none())
}

fn note_of(w: &W, batch: u64) -> String {
    w.d.store.batch(batch).unwrap().unwrap().note
}

/// The log names of a batch's runs.
fn logs_of(w: &W, batch: u64) -> Vec<String> {
    let dir =
        w.d.cfg
            .task_dir(0)
            .parent()
            .unwrap()
            .join("batches")
            .join(batch.to_string());
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".log"))
        .collect()
}

struct Moved {
    w: W,
    second: TaskId,
    batch: u64,
    log: PathBuf,
    _dir: tempfile::TempDir,
}

/// Two batches, the second built on the first and done with its suite; then the base moves in a
/// file the suite covers, and the first lands.
fn the_batch_ahead_lands_on_a_moved_base() -> Moved {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let gate = dir.path().join("gate");
    std::fs::write(&gate, "").unwrap();
    let checks = logging_checks(&log);
    let build = "#!/bin/sh\necho \"built $1\"\n";
    let w = lw::world_built_extra(
        LANDING,
        "[schedule.nightly]\nkind = \"suites\"\nsuites = [\"alpha\"]\nwhen_quiet = \"240h\"\n",
        &[
            ("checks.sh", &checks),
            ("real-checks.sh", lw::CHECKS),
            ("build.sh", build),
        ],
        false,
    );
    // The gate holds a tree without `one.txt`, so the first batch and not the one on top of it.
    let first = w.task(
        "first",
        &[("a/x.txt", "1"), ("a/gate.alpha", gate.to_str().unwrap())],
    );
    wait_for("the first batch to be in its suite", 240, || {
        dir.path().join("gate.entered").exists()
    });
    let second = w.task("second", &[("c/one.txt", "1")]);
    let mut batch = 0;
    wait_for("the second batch to wait for the first", 240, || {
        batch = batch_of(&w, second).unwrap_or(0);
        batch != 0 && waiting_ahead(&w, batch)
    });
    w.s.push_files(&[("a/other.txt", "o")], "the base moves");
    std::fs::remove_file(&gate).unwrap();
    wait_for("both to land", 240, || w.landed(first) && w.landed(second));
    assert!(w.on_main("a/x.txt") && w.on_main("c/one.txt") && w.on_main("a/other.txt"));
    Moved {
        w,
        second,
        batch,
        log,
        _dir: dir,
    }
}

#[test]
fn a_stacked_batch_keeps_its_result_when_the_batch_ahead_lands_on_a_moved_base() {
    let m = the_batch_ahead_lands_on_a_moved_base();
    let runs = std::fs::read_to_string(&m.log).unwrap();
    let count = |what: &str| runs.lines().filter(|l| *l == what).count();
    // Once for each batch: the stacked one did not run its suite again.
    assert_eq!(count("check alpha"), 2, "{runs}");
    let note = note_of(&m.w, m.batch);
    assert!(note.contains("only the base's new commits"), "{note}");
    assert!(!note.contains("rebuilt"), "{note}");
    // Lint and the build ran again on its final tree.
    let logs = logs_of(&m.w, m.batch);
    for what in ["fold-floor-alpha", "fold-lint"] {
        assert!(logs.iter().any(|n| n.contains(what)), "{what}: {logs:?}");
    }
}

#[test]
fn a_stacked_batch_owes_the_suites_a_moved_base_did_not_rerun() {
    let m = the_batch_ahead_lands_on_a_moved_base();
    let debts = m.w.d.store.debts(Some(m.second.0), false).unwrap();
    let owed: Vec<_> = debts
        .iter()
        .filter(|r| r.scope == "suite:alpha" && r.reason.starts_with(OWED_TO_FULL_TEST))
        .collect();
    assert_eq!(owed.len(), 1, "{debts:?}");
    assert_eq!(owed[0].status, "open");
}

#[test]
fn a_batch_ahead_that_lost_a_member_still_rebuilds_the_stacked_one() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let gate = dir.path().join("gate");
    std::fs::write(&gate, "").unwrap();
    let checks = logging_checks(&log);
    let w = lw::world(
        &LANDING
            .replace("\"1s\"", "\"5s\"")
            .replace("max_size = 1", "max_size = 2"),
        &[("checks.sh", &checks), ("real-checks.sh", lw::CHECKS)],
    );
    let gone = w.task("gone", &[("a/gone.txt", "1")]);
    let stays = w.task(
        "stays",
        &[("a/x.txt", "1"), ("a/gate.alpha", gate.to_str().unwrap())],
    );
    wait_for("the first batch to be in its suite", 240, || {
        dir.path().join("gate.entered").exists()
    });
    let second = w.task("second", &[("c/one.txt", "1")]);
    let mut batch = 0;
    wait_for("the second batch to wait for the first", 240, || {
        batch = batch_of(&w, second).unwrap_or(0);
        batch != 0 && waiting_ahead(&w, batch)
    });
    w.d.emit(EventKind::Canceled {
        task: gone,
        delete_branch: false,
    })
    .unwrap();
    wait_for("the second batch to be rebuilt", 240, || {
        note_of(&w, batch).contains("did not land the tree")
    });
    std::fs::remove_file(&gate).unwrap();
    wait_for("the rest to land", 240, || {
        w.landed(stays) && w.landed(second)
    });
    assert!(!w.on_main("a/gone.txt"));
    let note = note_of(&w, batch);
    assert!(!note.contains("only the base's new commits"), "{note}");
}
