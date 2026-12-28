// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 2809, amending 2200: the landing exit tier runs the batch's own scripts and reds plus
//! the scripts the exit-coverage map picks for the batch's changed files, while the budget allows.
//! No map, or a map older than `MAX_AGE_SECS`, leaves the own scripts only. No timing assertions:
//! the budget is counted in script weights.

use mason_daemon::exitcov::{
    self, Entry, ExitMap, FileDiff, Hunk, Selection, Status, MAX_AGE_SECS,
};
use mason_daemon::suites::landing_exit_scripts;
use std::collections::{BTreeMap, BTreeSet};

const SRC: &str = "crates/x/src/a.rs";
const NOW: u64 = 10 * MAX_AGE_SECS;

fn p(id: &str) -> String {
    format!("scripts/exit/{id}.sh")
}

fn map_at(made_at: u64, ids: &[&str]) -> ExitMap {
    let mut m = ExitMap {
        commit: "c1".into(),
        made_at,
        traced: true,
        ..Default::default()
    };
    for id in ids {
        m.scripts.insert(
            p(id),
            Entry {
                hash: 1,
                files: BTreeSet::from([SRC.to_string()]),
                at: made_at,
                ..Entry::default()
            },
        );
    }
    m
}

/// The selection of a batch that edits a line of `SRC`, over the scripts of `m`.
fn select_for(m: &ExitMap) -> Selection {
    let scripts: BTreeMap<String, u64> = m.scripts.keys().map(|k| (k.clone(), 1)).collect();
    let diffs = vec![FileDiff {
        path: SRC.into(),
        status: Status::Modified,
        hunks: vec![Hunk {
            old_start: 3,
            old_len: 1,
            new_start: 3,
            new_len: 1,
            removed: vec!["let x = 1;".into()],
            added: vec!["let x = 2;".into()],
        }],
    }];
    let tracked = vec![SRC.to_string()];
    let read = |_: &str, _: bool| None;
    exitcov::select(&exitcov::Ctx {
        map: Some(m),
        scripts: &scripts,
        diffs: &diffs,
        moved: None,
        tracked: &tracked,
        read: &read,
    })
}

/// What the tier's list is for a batch with own script `s20` and a map made at `made_at`, read at
/// `NOW` as the daemon reads it.
fn list(
    map: Option<ExitMap>,
    cargo_only: &[&str],
    budget: u64,
) -> (Vec<String>, exitcov::LandingPicks) {
    let own = vec![p("s20")];
    let w: BTreeMap<String, u64> = ["s10", "s11", "s12", "s13", "s20"]
        .iter()
        .map(|s| (s.to_string(), 100))
        .collect();
    let fails: BTreeMap<String, u64> = [("s11", 1), ("s12", 5), ("s13", 3)]
        .iter()
        .map(|(s, c)| (s.to_string(), *c))
        .collect();
    let fresh = map.and_then(|m| exitcov::fresh(m, NOW));
    let picks = match &fresh {
        Some(m) => exitcov::landing_picks(
            &select_for(m),
            &own,
            &|s| cargo_only.iter().any(|c| p(c) == s),
            &w,
            &fails,
            budget,
        ),
        None => exitcov::LandingPicks::default(),
    };
    let mut l = landing_exit_scripts(&own, &[]);
    l.extend(picks.run.iter().cloned());
    l.sort();
    (l, picks)
}

#[test]
fn map_picks_join_own_scripts() {
    let m = map_at(NOW - 10, &["s10"]);
    let (l, _) = list(Some(m), &[], exitcov::LANDING_BUDGET_S);
    assert_eq!(l, vec![p("s10"), p("s20")]);
}

#[test]
fn no_map_or_stale_map_is_own_only() {
    let (l, picks) = list(None, &[], exitcov::LANDING_BUDGET_S);
    assert_eq!(l, vec![p("s20")]);
    assert!(picks.run.is_empty() && picks.left.is_empty());
    let stale = map_at(NOW - MAX_AGE_SECS - 1, &["s10"]);
    let (l, _) = list(Some(stale), &[], exitcov::LANDING_BUDGET_S);
    assert_eq!(l, vec![p("s20")]);
}

#[test]
fn budget_keeps_highest_failure_scripts() {
    let m = map_at(NOW - 10, &["s11", "s12", "s13"]);
    // The own script s20 takes 100 s of 300, so two of the three picks fit.
    let (l, picks) = list(Some(m), &[], 300);
    assert_eq!(l, vec![p("s12"), p("s13"), p("s20")]);
    assert_eq!(picks.left, vec![p("s11")]);
    let note = picks.note();
    assert!(note.contains("left to the nightly: 1 scripts"), "{note}");
    assert!(note.contains("s11"), "{note}");
}

#[test]
fn cargo_credited_script_is_not_added() {
    let m = map_at(NOW - 10, &["s10", "s11"]);
    let (l, picks) = list(Some(m), &["s11"], exitcov::LANDING_BUDGET_S);
    assert_eq!(l, vec![p("s10"), p("s20")]);
    assert!(picks.left.is_empty());
    assert!(exitcov::is_cargo_only(
        "#!/bin/bash\n# mason: cargo-only\ncargo test -q\n"
    ));
    assert!(!exitcov::is_cargo_only("#!/bin/bash\ncargo test -q\n"));
}
