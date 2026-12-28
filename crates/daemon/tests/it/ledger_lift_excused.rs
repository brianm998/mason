// SPDX-License-Identifier: GPL-3.0-or-later

//! A `~ledger` re-run that is red only for a test already excused as red at the base still
//! clears the entries whose tests it executed and passed, and leaves the excused one.

use crate::support;
use mason_core::TrustSource;
use support::lw::*;
use support::*;

/// `t_one` and `t_two` pass; `t_bad` fails, as it does at the base.
const CHECKS: &str = "#!/bin/sh\nshift\necho \"ok 1 - t_one\"\necho \"ok 2 - t_two\"\necho \"not ok 3 - t_bad\"\necho \"1..3\"\nexit 1\n";

const TOML: &str = "window = \"2s\"\nmax_size = 3\nknown_red_max = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn tests_in_ledger(w: &W) -> Vec<String> {
    w.d.store
        .ledger()
        .unwrap()
        .into_iter()
        .filter(|r| r.suite == "integration" && r.source == "base")
        .map(|r| r.test)
        .collect()
}

#[test]
fn a_ledger_rerun_red_only_for_excused_tests_clears_the_owed_entries() {
    let w = world_rerun(TOML, &[("checks.sh", CHECKS)]);
    // Filed, never landed (claims are paused). A landed fix owes a re-run, which the daemon starts
    // on its own thread in the same checkout as the `ledger_run` below, removing it mid-run.
    let fix = file_task_as(&w.d, "the fix", "x", true, TrustSource::Owner, false);
    let t = now();
    for test in ["t_one", "t_two", "t_bad"] {
        w.d.store
            .ledger_seen_red_with(
                "integration",
                test,
                "base",
                "0123456789abcdef",
                t,
                "e",
                "scratch",
                t + mason_store::KNOWN_RED_TTL_MS,
            )
            .unwrap();
    }
    // The fix task owns the two that pass; `t_bad` belongs to a fix that has not landed.
    w.d.store
        .ledger_set_fix("integration", "t_one", fix.0)
        .unwrap();
    w.d.store
        .ledger_set_fix("integration", "t_two", fix.0)
        .unwrap();
    let report = mason_daemon::suites::ledger_run(&w.d, fix).unwrap();
    assert!(report.contains("lifted 2 entries"), "{report}");
    assert_eq!(tests_in_ledger(&w), vec!["t_bad".to_string()]);
    // What the re-run saw red at the base goes under the suite's own name, not the run's.
    let rows = w.d.store.ledger().unwrap();
    assert!(rows.iter().all(|r| r.suite == "integration"), "{rows:?}");
}

/// An entry stored under `<suite>~ledger` (a re-run or a regressed quarantine wrote it there) is
/// re-run as the suite it names: a pass lifts it, a red one is reopened where it is.
#[test]
fn an_entry_stored_under_the_reruns_name_is_rerun_and_lifted() {
    let w = world_rerun(TOML, &[("checks.sh", CHECKS)]);
    let fix = file_task_as(&w.d, "the fix", "x", true, TrustSource::Owner, false);
    let t = now();
    for test in ["t_one", "t_bad"] {
        w.d.store
            .ledger_seen_red_with(
                "integration~ledger",
                test,
                "base",
                "0123456789abcdef",
                t,
                "e",
                "scratch",
                t + mason_store::KNOWN_RED_TTL_MS,
            )
            .unwrap();
        w.d.store
            .ledger_set_fix("integration~ledger", test, fix.0)
            .unwrap();
    }
    // What a `worktree add` killed part way leaves of the re-run's checkout: a locked entry
    // with no directory.
    let wt = w.d.cfg.task_dir(fix.0).join("ledger").join("wt");
    let repo = w.s.repo.clone();
    let arg = wt.to_string_lossy().into_owned();
    std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
    mason_landing::git::run(&repo, &["worktree", "add", "--detach", &arg]).unwrap();
    mason_landing::git::run(&repo, &["worktree", "lock", &arg]).unwrap();
    std::fs::remove_dir_all(&wt).unwrap();
    let report = mason_daemon::suites::ledger_run(&w.d, fix).unwrap();
    assert!(report.contains("lifted 1 entries"), "{report}");
    let rows = w.d.store.ledger().unwrap();
    assert!(!rows.iter().any(|r| r.test == "t_one"), "{rows:?}");
    let bad = rows
        .iter()
        .find(|r| r.suite == "integration~ledger" && r.test == "t_bad")
        .expect("the red one stays");
    assert!(bad.note.contains("still red"), "{}", bad.note);
}
