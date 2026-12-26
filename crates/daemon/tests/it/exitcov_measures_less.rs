// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 3471: the exit-script coverage job keeps a young entry a change may have altered, the
//! selection still picks its script, and a day's runner hours are bounded. Over a real repository
//! and hand-made maps; no timing: the clock is an argument.

use mason_daemon::exitcov::{
    decide, fresh, git_in_dir, script_hash, Entry, ExitMap, Selection, MAX_AGE_SECS,
};
use mason_daemon::exitcov_job::{
    assess, charge, left_text, merge, parse_runner_hours, plan, spent, within_bound, Assess, Why,
    RUNNER_HOURS_A_DAY, SHARD_OVERHEAD_SECS,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const A: &str = "crates/x/src/a.rs";
const B: &str = "crates/x/src/b.rs";
const DAY: u64 = 24 * 3600;

fn put(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn git(root: &Path, args: &[&str]) -> String {
    let mut a = vec![
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "-c",
        "commit.gpgsign=false",
    ];
    a.extend_from_slice(args);
    git_in_dir(root, &a, None).unwrap().trim().to_string()
}

fn run_in(root: &Path) -> impl Fn(&[&str], Option<&[u8]>) -> Result<String, String> + '_ {
    move |a, i| git_in_dir(root, a, i)
}

fn commit(root: &Path) -> String {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "c"]);
    git(root, &["rev-parse", "HEAD"])
}

fn path(n: u32) -> String {
    format!("scripts/exit/s{n}.sh")
}

fn script(n: u32) -> String {
    format!("#!/usr/bin/env bash\necho {n}\n")
}

fn entry(n: u32, fns: &[(&str, &str)], commit: &str, at: u64) -> Entry {
    Entry {
        hash: script_hash(&script(n)),
        fns: fns.iter().map(|(f, n)| format!("{f}::{n}")).collect(),
        files: fns.iter().map(|(f, _)| f.to_string()).collect(),
        commit: commit.into(),
        at,
        secs: 0,
        ..Entry::default()
    }
}

fn a_rs(start: &str, own: &str) -> String {
    format!("fn start() {{\n    {start}\n}}\n\nfn own() {{\n    {own}\n}}\n")
}

fn b_rs(helper: &str, deeper: &str, other: &str) -> String {
    format!(
        "fn helper() {{\n    {helper}\n}}\n\nfn deeper() {{\n    {deeper}\n}}\n\n\
         fn other() {{\n    {other}\n}}\n"
    )
}

/// Six scripts. s1 to s5 run `start`; s1 also `own`; s6 runs all of `b.rs`.
fn repo() -> (tempfile::TempDir, String, ExitMap) {
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    git(r, &["init", "-q", "-b", "main"]);
    put(r, A, &a_rs("1;", "1;"));
    put(r, B, &b_rs("deeper();", "2;", "3;"));
    for n in 1..=6 {
        put(r, &path(n), &script(n));
    }
    let c1 = commit(r);
    let mut m = ExitMap {
        commit: c1.clone(),
        made_at: 100,
        traced: true,
        ..ExitMap::default()
    };
    m.scripts.insert(
        path(1),
        entry(1, &[(A, "start"), (A, "own")], &c1, 100),
    );
    for n in 2..=5 {
        m.scripts
            .insert(path(n), entry(n, &[(A, "start")], &c1, 100));
    }
    m.scripts.insert(
        path(6),
        entry(6, &[(B, "helper"), (B, "deeper"), (B, "other")], &c1, 100),
    );
    (t, c1, m)
}

/// A pass at `tip` that measures nothing.
fn keep(root: &Path, old: &ExitMap, tip: &str, now: u64) -> (Assess, ExitMap) {
    let a = assess(&run_in(root), Some(old), tip, now).unwrap();
    let m = merge(tip, now, Some(old), &a, &[]);
    (a, m)
}

fn picks(root: &Path, m: &ExitMap, base: &str, head: &str) -> Selection {
    decide(&run_in(root), Some(m), base, head, None).unwrap().0
}

fn names(s: &Selection) -> Vec<&str> {
    s.picked.keys().map(String::as_str).collect()
}

#[test]
fn an_affected_script_with_a_young_entry_is_not_measured() {
    let (t, c1, old) = repo();
    let r = t.path();
    put(r, A, &a_rs("2;", "1;"));
    let c2 = commit(r);
    let (a, m) = keep(r, &old, &c2, 100 + DAY);
    // Start-up code: every script that ran it is affected, none is measured, all are kept.
    assert_eq!(a.affected.len(), 5);
    assert!(a.todo.is_empty(), "{:?}", a.todo);
    assert_eq!(m.scripts.len(), 6);
    assert_eq!(m.scripts[&path(2)].commit, c1, "the old commit marks it");
    // Old enough, they are measured.
    let late = assess(&run_in(r), Some(&old), &c2, 100 + MAX_AGE_SECS / 2).unwrap();
    assert_eq!(late.todo.get(&path(2)), Some(&Why::Aged));
    // A function one script runs is worth measuring early.
    put(r, A, &a_rs("1;", "2;"));
    let c3 = commit(r);
    let a = assess(&run_in(r), Some(&old), &c3, 100 + DAY).unwrap();
    assert_eq!(a.todo, BTreeMap::from([(path(1), Why::Affected)]));
}

#[test]
fn a_kept_entry_still_picks_its_script_when_its_code_changes() {
    let (t, _, old) = repo();
    let r = t.path();
    put(r, A, &a_rs("2;", "1;"));
    let c2 = commit(r);
    let (_, m) = keep(r, &old, &c2, 100 + DAY);
    put(r, A, &a_rs("3;", "1;"));
    let c3 = commit(r);
    assert_eq!(
        names(&picks(r, &m, &c2, &c3)),
        [path(1), path(2), path(3), path(4), path(5)]
    );
    // A function none of them lists or newly calls picks only the script that ran it.
    put(r, A, &a_rs("2;", "1;"));
    put(r, B, &b_rs("deeper();", "2;", "4;"));
    let c4 = commit(r);
    assert_eq!(names(&picks(r, &m, &c2, &c4)), [path(6)]);
}

#[test]
fn a_newly_called_function_still_picks_the_script() {
    let (t, _, old) = repo();
    let r = t.path();
    // `start` now calls `helper`, which calls `deeper`; no entry of s1 to s5 lists either.
    put(r, A, &a_rs("helper();", "1;"));
    let c2 = commit(r);
    let (_, m) = keep(r, &old, &c2, 100 + DAY);
    let all: Vec<String> = (1..=6).map(path).collect();
    put(r, B, &b_rs("deeper(); 9;", "2;", "3;"));
    let c3 = commit(r);
    assert_eq!(names(&picks(r, &m, &c2, &c3)), all);
    // Indirectly called too.
    put(r, B, &b_rs("deeper();", "9;", "3;"));
    let c4 = commit(r);
    assert_eq!(names(&picks(r, &m, &c2, &c4)), all);
    // One it does not call is still only its runner's.
    put(r, B, &b_rs("deeper();", "2;", "9;"));
    let c5 = commit(r);
    assert_eq!(names(&picks(r, &m, &c2, &c5)), [path(6)]);
    // The entry's commit cannot be read: nothing can be shown, so the script runs.
    let mut lost = m.clone();
    lost.scripts.get_mut(&path(2)).unwrap().commit = "0".repeat(40);
    assert!(picks(r, &lost, &c2, &c5).picked.contains_key(&path(2)));
}

fn todo_of(v: &[(u32, Why)]) -> BTreeMap<String, Why> {
    v.iter().map(|(n, w)| (path(*n), *w)).collect()
}

fn minutes(n: std::ops::RangeInclusive<u32>, secs: u64) -> BTreeMap<String, u64> {
    n.map(|n| (path(n), secs)).collect()
}

#[test]
fn unmapped_and_edited_scripts_are_measured_first() {
    let todo = todo_of(&[
        (1, Why::Affected),
        (2, Why::Aged),
        (3, Why::Retry),
        (4, Why::Edited),
        (5, Why::Unmapped),
    ]);
    let known = minutes(1..=5, 60);
    let (_, lines) = plan(&todo, &BTreeMap::new(), &known);
    let order: Vec<&str> = lines.iter().map(|(_, p)| p.as_str()).collect();
    assert_eq!(order, [path(5), path(4), path(3), path(2), path(1)]);
    // Room for two: the unmapped and the edited one.
    let (taken, left) = within_bound(
        &todo,
        None,
        &BTreeMap::new(),
        &known,
        SHARD_OVERHEAD_SECS + 120,
    );
    assert_eq!(taken, todo_of(&[(5, Why::Unmapped), (4, Why::Edited)]));
    assert_eq!(left.len(), 3);
}

#[test]
fn the_daily_hours_bound_stops_a_pass_cleanly() {
    assert_eq!(parse_runner_hours("").unwrap(), RUNNER_HOURS_A_DAY);
    assert_eq!(RUNNER_HOURS_A_DAY, 20);
    assert_eq!(
        parse_runner_hours("[exitcov]\nrunner_hours_a_day = 5\n").unwrap(),
        5
    );
    assert!(parse_runner_hours("[exitcov]\nrunner_hours_a_day = -1\n").is_err());

    let d = tempfile::tempdir().unwrap();
    charge(d.path(), 1000, 3600);
    charge(d.path(), 2000, 1800);
    assert_eq!(spent(d.path(), 3000), 5400);
    // A day later the first run no longer counts.
    assert_eq!(spent(d.path(), 1000 + DAY), 1800);

    let todo: BTreeMap<String, Why> = (1..=100).map(|n| (path(n), Why::Unmapped)).collect();
    let known = minutes(1..=100, 600);
    let limit = 4 * 3600;
    let (taken, left) = within_bound(&todo, None, &BTreeMap::new(), &known, limit);
    let shards = plan(&taken, &BTreeMap::new(), &known).0 as u64;
    assert!(!taken.is_empty());
    assert!(taken.len() as u64 * 600 + shards * SHARD_OVERHEAD_SECS <= limit);
    assert_eq!(taken.len() + left.len(), 100);
    let text = left_text(&left, limit);
    assert!(
        text.contains(&format!("{} scripts left", left.len())) && text.contains("not in the map"),
        "{text}"
    );
    // Nothing left of the day: nothing is measured.
    let (taken, left) = within_bound(&todo, None, &BTreeMap::new(), &known, 0);
    assert!(taken.is_empty() && left.len() == 100);
}

#[test]
fn every_script_is_measured_within_the_maps_age_limit() {
    const N: u32 = 300;
    let t = tempfile::tempdir().unwrap();
    let r = t.path();
    git(r, &["init", "-q", "-b", "main"]);
    put(r, A, &a_rs("1;", "1;"));
    for n in 1..=N {
        put(r, &path(n), &script(n));
    }
    let tip = commit(r);
    // 300 scripts of ten minutes: 50 hours of work, against 20 hours a day.
    let weights: BTreeMap<String, u64> = (1..=N).map(|n| (format!("s{n}"), 400)).collect();
    let known = minutes(1..=N, 600);
    let mut map: Option<ExitMap> = None;
    for day in 1..=30u64 {
        let now = day * DAY;
        let a = assess(&run_in(r), map.as_ref(), &tip, now).unwrap();
        let (taken, _) = within_bound(
            &a.todo,
            map.as_ref(),
            &weights,
            &known,
            RUNNER_HOURS_A_DAY * 3600,
        );
        let measured = ExitMap {
            commit: tip.clone(),
            made_at: now,
            traced: true,
            scripts: (1..=N)
                .filter(|n| taken.contains_key(&path(*n)))
                .map(|n| (path(n), entry(n, &[(A, "start")], &tip, now)))
                .collect(),
            skipped: BTreeMap::new(),
        };
        let m = merge(&tip, now, map.as_ref(), &a, &[measured]);
        if day >= 4 {
            let usable = fresh(m.clone(), now + DAY - 1).unwrap();
            let have: BTreeSet<&String> = usable.scripts.keys().collect();
            assert_eq!(have.len(), N as usize, "day {day}");
        }
        map = Some(m);
    }
}
