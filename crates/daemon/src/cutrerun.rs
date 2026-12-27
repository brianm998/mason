// SPDX-License-Identifier: GPL-3.0-or-later

//! A run that was cut off reruns only what did not finish (decision 2463).
//!
//! A cargo-workspace run stopped at its limit prints one block per test executable
//! (`Running <src> (<exe>)` ... `test result:`); the executables whose block ended passed. The
//! rerun of a cut-off landing batch takes the batch's own pick, leaves out the groups whose every
//! executable finished green, and runs the rest, so one slow or hung test costs the executables
//! after it and not the whole pick. A test still running at the kill whose run is far past its
//! recorded time is named, and runs in a shard of its own.
//!
//! A sharded run's log is its shards' outputs one after the other, each under a
//! `--- shard K ---` heading (`--- shard K (finished) ---` for a shard that ended on its own). A
//! finished shard ran everything it was given; an executable counts as done only when every
//! shard that was cut off ended its block for it, so a shard that never reached an executable
//! leaves it to run again. When the log cannot say what finished (it names a failure, shows no
//! finished executable, or a group of the pick cannot be placed) there is no plan, and the whole
//! pick runs again once, as before.
//!
//! Everything here is pure given the log text, the units of the workspace
//! ([`crate::resume::units`]) and the recorded test times.

use crate::resume::{blocks, matches, Block, Kind, Unit};
use std::collections::{BTreeMap, BTreeSet};

/// A test still running at the kill is named as the hang when its reported run time is at least
/// this many times its recorded median.
pub const HANG_FACTOR: u64 = 5;

/// The heading of one shard's output in a cut-off run's log.
pub fn shard_heading(shard: u32, finished: bool) -> String {
    if finished {
        format!("--- shard {shard} (finished) ---\n")
    } else {
        format!("--- shard {shard} ---\n")
    }
}

struct Section {
    finished: bool,
    text: String,
}

/// The log's sections: one per shard heading, or the whole log as one cut-off section.
fn sections(log: &str) -> Vec<Section> {
    let mut out: Vec<Section> = vec![];
    for line in log.split_inclusive('\n') {
        let t = line.trim_end();
        if t.starts_with("--- shard ") && t.ends_with(" ---") {
            out.push(Section {
                finished: t.contains("(finished)"),
                text: String::new(),
            });
        } else if let Some(s) = out.last_mut() {
            s.text.push_str(line);
        } else {
            out.push(Section {
                finished: false,
                text: line.to_string(),
            });
        }
    }
    out
}

/// Does the log show a failure? A cut-off run that names one is not continued: its red is
/// handled as any red is.
fn shows_failure(log: &str) -> bool {
    log.lines().any(|l| {
        let t = l.trim();
        t.starts_with("test result: FAILED")
            || t.starts_with("error: test failed")
            || (t.starts_with("test ") && t.ends_with(" ... FAILED"))
    })
}

/// Did the cut-off section's blocks end every executable of unit `u`, and leave none open?
fn done_in(u: &Unit, blocks: &[Block]) -> bool {
    u.srcs.iter().all(|s| {
        let one = Unit {
            srcs: vec![s.clone()],
            ..u.clone()
        };
        let mine: Vec<&Block> = blocks.iter().filter(|b| matches(&one, b)).collect();
        !mine.is_empty() && mine.iter().all(|b| b.done)
    })
}

/// For each unit, whether the cut-off run finished it. `None`: the log cannot say (it shows a
/// failure, or no section was cut off).
pub fn finished_units(units: &[Unit], log: &str) -> Option<Vec<bool>> {
    if shows_failure(log) {
        return None;
    }
    finished_blocks(units, log)
}

/// [`finished_units`] whatever the log says about failures. `None`: no section was cut off.
fn finished_blocks(units: &[Unit], log: &str) -> Option<Vec<bool>> {
    let cut: Vec<Vec<Block>> = sections(log)
        .iter()
        .filter(|s| !s.finished)
        .map(|s| blocks(&s.text))
        .collect();
    if cut.is_empty() {
        return None;
    }
    Some(
        units
            .iter()
            .map(|u| cut.iter().all(|b| done_in(u, b)))
            .collect(),
    )
}

/// The units a group of a pick (`-p pkg [--lib|--bins|--bin b|--test t|--doc]... [-- filters]`)
/// runs, by index into `units`. `None` for a group this cannot place.
pub fn group_units(units: &[Unit], group: &str) -> Option<Vec<usize>> {
    let head = match group.find(" -- ") {
        Some(i) => &group[..i],
        None => group.strip_suffix(" --").unwrap_or(group),
    };
    let words: Vec<&str> = head.split_whitespace().collect();
    let (mut pkg, mut lib, mut bins, mut doc) = (None, false, false, false);
    let mut tests: BTreeSet<&str> = BTreeSet::new();
    let mut i = 0;
    while i < words.len() {
        match words[i] {
            "-p" | "--package" => {
                pkg = Some(*words.get(i + 1)?);
                i += 1;
            }
            "--lib" => lib = true,
            "--bins" => bins = true,
            // One binary: its unit is the package's bins, rerun whole when it did not finish.
            "--bin" => {
                words.get(i + 1)?;
                bins = true;
                i += 1;
            }
            "--test" => {
                tests.insert(*words.get(i + 1)?);
                i += 1;
            }
            "--doc" => doc = true,
            _ => return None,
        }
        i += 1;
    }
    let pkg = pkg?;
    let all = !lib && !bins && !doc && tests.is_empty();
    let idx: Vec<usize> = units
        .iter()
        .enumerate()
        .filter(|(_, u)| {
            u.pkg == pkg
                && (all
                    || match &u.kind {
                        Kind::Lib => lib,
                        Kind::Bins => bins,
                        Kind::Doc => doc,
                        Kind::Test(t) => tests.contains(t.as_str()),
                    })
        })
        .map(|(i, _)| i)
        .collect();
    (!idx.is_empty()).then_some(idx)
}

/// What of a pick runs again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rest {
    /// The groups to run: the pick's groups with an executable that did not finish. A
    /// whole-package group that is part finished is cut to the executables left, so the doc
    /// tests that cargo runs last do not keep a finished library in the rerun.
    pub rest: Vec<String>,
    /// How many test executables of the pick finished green in the cut-off run.
    pub kept: usize,
    /// How many the pick has.
    pub total: usize,
}

impl Rest {
    /// For the batch note.
    pub fn note(&self) -> String {
        format!(
            "{} of {} test executables had finished green in the cut-off run and were kept; reran {}",
            self.kept,
            self.total,
            self.total - self.kept
        )
    }
}

/// The groups that run the units `idx` (all of one package) alone.
fn render_units(units: &[Unit], idx: &[usize]) -> Vec<String> {
    let pkg = &units[idx[0]].pkg;
    let mut s = format!("-p {pkg}");
    let (mut any, mut doc) = (false, false);
    for i in idx {
        match &units[*i].kind {
            Kind::Lib => s.push_str(" --lib"),
            Kind::Bins => s.push_str(" --bins"),
            Kind::Test(t) => s.push_str(&format!(" --test {t}")),
            Kind::Doc => {
                doc = true;
                continue;
            }
        }
        any = true;
    }
    let mut out = vec![];
    if any {
        out.push(s);
    }
    if doc {
        out.push(format!("-p {pkg} --doc"));
    }
    out
}

/// The part of `pick` the cut-off run `log` did not finish. `None` (the whole pick runs again)
/// when the log cannot say, nothing finished, or everything did (a cut-off run's exit status is
/// unknown).
pub fn rest_of_pick(units: &[Unit], log: &str, pick: &[String]) -> Option<Rest> {
    rest_after(units, &finished_units(units, log)?, pick)
}

fn rest_after(units: &[Unit], done: &[bool], pick: &[String]) -> Option<Rest> {
    let (mut rest, mut kept, mut total) = (vec![], 0, 0);
    for g in pick {
        let idx = group_units(units, g)?;
        let finished = idx.iter().filter(|i| done[**i]).count();
        total += idx.len();
        kept += finished;
        if finished == idx.len() {
            continue;
        }
        if finished > 0 && !g.contains(" -- ") {
            let left: Vec<usize> = idx.iter().copied().filter(|i| !done[*i]).collect();
            rest.extend(render_units(units, &left));
        } else {
            rest.push(g.clone());
        }
    }
    (kept > 0 && !rest.is_empty()).then_some(Rest { rest, kept, total })
}

/// The part of a task's test step's run `log` that did not finish (decision 3834). Unlike
/// [`rest_of_pick`] the log may show failures, as long as every `test <name> ... FAILED` line
/// names one of `set_aside` (flaky, quarantined or red at the base): an executable that ended
/// with only those is finished. `pick`: the groups the run was given; `None`: it ran the whole
/// workspace. `None` (the whole pick runs again) for a failure not set aside, or as
/// [`rest_of_pick`].
pub fn task_rest(
    units: &[Unit],
    log: &str,
    pick: Option<&[String]>,
    set_aside: &[String],
) -> Option<Rest> {
    let other_failure = log.lines().any(|l| {
        l.trim()
            .strip_prefix("test ")
            .and_then(|t| t.rsplit_once(" ... "))
            .is_some_and(|(name, result)| {
                result.starts_with("FAILED") && !set_aside.iter().any(|a| a == name)
            })
    });
    if other_failure {
        return None;
    }
    let whole: Vec<String>;
    let pick = match pick {
        Some(p) => p,
        // One group of targets (and one of doc tests) per package.
        None => {
            let mut by_pkg: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
            for (i, u) in units.iter().enumerate() {
                by_pkg.entry(u.pkg.as_str()).or_default().push(i);
            }
            whole = by_pkg
                .values()
                .flat_map(|idx| render_units(units, idx))
                .collect();
            &whole
        }
    };
    rest_after(units, &finished_blocks(units, log)?, pick)
}

/// The tests libtest reported "has been running for over N seconds" that never printed a result,
/// with that N.
fn slow_tests(log: &str) -> Vec<(String, u64)> {
    let mut slow: Vec<(String, u64)> = vec![];
    let mut done: BTreeSet<&str> = BTreeSet::new();
    for l in log.lines() {
        let Some(rest) = l.trim().strip_prefix("test ") else {
            continue;
        };
        if let Some((name, after)) = rest.split_once(" has been running for over ") {
            let secs = after
                .split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            if !slow.iter().any(|(n, _)| n == name) {
                slow.push((name.to_string(), secs));
            }
        } else if let Some((name, _)) = rest.split_once(" ... ") {
            done.insert(name);
        }
    }
    slow.retain(|(n, _)| !done.contains(n.as_str()));
    slow
}

/// The likely hang of a cut-off run: the tests still running at the kill whose reported run time
/// is at least [`HANG_FACTOR`] times their recorded median (`medians`, in ms). A test with no
/// recorded time is not named on time alone.
pub fn hang_tests(log: &str, medians: &BTreeMap<String, u64>) -> Vec<String> {
    slow_tests(log)
        .into_iter()
        .filter(|(name, secs)| {
            medians.get(name).is_some_and(|m| {
                secs.saturating_mul(1000) >= HANG_FACTOR.saturating_mul((*m).max(1))
            })
        })
        .map(|(n, _)| n)
        .collect()
}

/// Put `names` in a shard of their own among `lists` (one list per shard): they leave the
/// other lists and fill the last one, whose own tests move to the one before. With a single list nothing can be isolated.
pub fn isolate(lists: Vec<Vec<String>>, names: &[String]) -> Vec<Vec<String>> {
    if names.is_empty() || lists.len() < 2 {
        return lists;
    }
    let mut out: Vec<Vec<String>> = lists
        .into_iter()
        .map(|l| l.into_iter().filter(|t| !names.contains(t)).collect())
        .collect();
    let last = out.len() - 1;
    // What the last shard had moves to the one before it.
    let moved = std::mem::take(&mut out[last]);
    out[last - 1].extend(moved);
    out[last - 1].sort();
    let mut own: Vec<String> = names.to_vec();
    own.sort();
    own.dedup();
    out[last] = own;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    fn units() -> Vec<Unit> {
        let t = |kind: &str, name: &str, src: &str| {
            json!({"kind": [kind], "name": name, "src_path": format!("/w/{src}"),
                "test": true, "doctest": kind == "lib"})
        };
        let meta = json!({
            "workspace_members": [],
            "packages": [
                {"id": "a", "name": "a", "manifest_path": "/w/crates/a/Cargo.toml",
                 "targets": [t("lib", "a", "crates/a/src/lib.rs"),
                             t("test", "one", "crates/a/tests/one.rs"),
                             t("test", "two", "crates/a/tests/two.rs")]},
                {"id": "b", "name": "b", "manifest_path": "/w/crates/b/Cargo.toml",
                 "targets": [t("lib", "b", "crates/b/src/lib.rs")]}
            ]
        });
        crate::resume::units(&meta, Path::new("/w")).unwrap()
    }

    fn block(src: &str, tests: &[&str], end: bool) -> String {
        let mut s = format!("     Running {src} (target/debug/deps/x-0123456789abcdef)\n");
        s.push_str(&format!("running {} tests\n", tests.len()));
        for t in tests {
            s.push_str(&format!("test {t} ... ok\n"));
        }
        if end {
            s.push_str("\ntest result: ok. 1 passed; 0 failed; 0 ignored\n\n");
        }
        s
    }

    fn g(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    /// Five groups over six executables: a's lib, one, two and doc tests, b's lib and doc tests.
    fn pick() -> Vec<String> {
        g(&[
            "-p a --lib",
            "-p a --test one",
            "-p a --test two",
            "-p a --doc",
            "-p b",
        ])
    }

    #[test]
    fn a_log_cut_in_the_third_executable_keeps_the_finished_groups_and_runs_the_others() {
        let log = format!(
            "   Compiling a\n{}{}{}",
            block("unittests crates/a/src/lib.rs", &["a::t1"], true),
            block("crates/a/tests/one.rs", &["one::t"], true),
            block("crates/a/tests/two.rs", &["two::t"], false),
        );
        let r = rest_of_pick(&units(), &log, &pick()).unwrap();
        assert_eq!((r.kept, r.total), (2, 6));
        assert_eq!(r.rest, g(&["-p a --test two", "-p a --doc", "-p b"]));
        assert!(
            r.note().starts_with("2 of 6 test executables"),
            "{}",
            r.note()
        );
    }

    #[test]
    fn a_log_that_shows_no_finished_executable_or_all_of_them_gives_no_plan() {
        let us = units();
        assert!(rest_of_pick(&us, "   Compiling a\n", &pick()).is_none());
        assert!(
            rest_of_pick(&us, &block("crates/a/tests/two.rs", &["t"], false), &pick()).is_none()
        );
        let all = format!(
            "{}{}{}Doc-tests a\nrunning 0 tests\n\ntest result: ok. 0 passed\n{}Doc-tests b\nrunning 0 tests\n\ntest result: ok. 0 passed\n",
            block("unittests crates/a/src/lib.rs", &["x"], true),
            block("crates/a/tests/one.rs", &["x"], true),
            block("crates/a/tests/two.rs", &["x"], true),
            block("unittests crates/b/src/lib.rs", &["x"], true),
        );
        assert!(rest_of_pick(&us, &all, &pick()).is_none());
    }

    #[test]
    fn a_log_that_names_a_failure_gives_no_plan() {
        let log = format!(
            "{}     Running crates/a/tests/one.rs (x)\ntest one::bad ... FAILED\n\ntest result: FAILED. 0 passed; 1 failed\n",
            block("unittests crates/a/src/lib.rs", &["a::t1"], true),
        );
        assert!(rest_of_pick(&units(), &log, &pick()).is_none());
    }

    #[test]
    fn a_group_that_cannot_be_placed_gives_no_plan() {
        let log = block("unittests crates/a/src/lib.rs", &["a::t1"], true);
        let mut p = pick();
        p.push("-p nowhere".into());
        assert!(rest_of_pick(&units(), &log, &p).is_none());
        let mut q = pick();
        q.push("--workspace".into());
        assert!(rest_of_pick(&units(), &log, &q).is_none());
    }

    #[test]
    fn a_filtered_group_is_placed_by_its_target_and_keeps_its_filters() {
        let log = format!(
            "{}{}",
            block("crates/a/tests/one.rs", &["one::t"], true),
            block("crates/a/tests/two.rs", &["two::t"], false),
        );
        let p = g(&["-p a --test one -- one:: x::", "-p a --test two -- two::"]);
        let r = rest_of_pick(&units(), &log, &p).unwrap();
        assert_eq!(r.kept, 1);
        assert_eq!(r.rest, g(&["-p a --test two -- two::"]));
    }

    #[test]
    fn a_shard_that_did_not_reach_an_executable_leaves_it_to_run_again() {
        // Shard 1 ended on its own. Shard 2 was cut off after `one`; shard 1's block for `two`
        // does not say that shard 2 ran its share of it.
        let log = format!(
            "{}{}{}{}{}",
            shard_heading(1, true),
            block("crates/a/tests/one.rs", &["one::a"], true),
            block("crates/a/tests/two.rs", &["two::a"], true),
            shard_heading(2, false),
            block("crates/a/tests/one.rs", &["one::b"], true),
        );
        let p = g(&["-p a --test one", "-p a --test two"]);
        let r = rest_of_pick(&units(), &log, &p).unwrap();
        assert_eq!(r.kept, 1);
        assert_eq!(r.rest, g(&["-p a --test two"]));
    }

    #[test]
    fn a_whole_package_group_that_is_part_finished_is_cut_to_what_is_left() {
        // Cargo runs the doc tests last: a cut-off run has finished the library and the
        // integration targets of `a` and not its doc tests.
        let log = format!(
            "{}{}",
            block("unittests crates/a/src/lib.rs", &["a::t1"], true),
            block("crates/a/tests/one.rs", &["one::t"], true),
        );
        let r = rest_of_pick(&units(), &log, &g(&["-p a", "-p b"])).unwrap();
        assert_eq!(r.rest, g(&["-p a --test two", "-p a --doc", "-p b"]));
        assert_eq!((r.kept, r.total), (2, 6));
    }

    #[test]
    fn an_open_block_in_any_cut_shard_keeps_the_executable_unfinished() {
        let log = format!(
            "{}{}{}{}",
            shard_heading(1, false),
            block("crates/a/tests/one.rs", &["one::a"], true),
            shard_heading(2, false),
            block("crates/a/tests/one.rs", &["one::b"], false),
        );
        assert!(finished_units(&units(), &log).unwrap().iter().all(|d| !d));
    }

    #[test]
    fn a_log_of_finished_shards_only_has_nothing_cut() {
        let log = format!(
            "{}{}",
            shard_heading(1, true),
            block("crates/a/tests/one.rs", &["one::a"], true),
        );
        assert!(finished_units(&units(), &log).is_none());
    }

    fn medians(m: &[(&str, u64)]) -> BTreeMap<String, u64> {
        m.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    #[test]
    fn a_test_running_far_past_its_recorded_time_is_named_the_hang() {
        let log = "test slow::fast_one has been running for over 60 seconds\n\
                   test slow::not_yet has been running for over 60 seconds\n\
                   test slow::no_record has been running for over 60 seconds\n";
        let m = medians(&[("slow::fast_one", 1_200), ("slow::not_yet", 50_000)]);
        // 60 s is 50 times 1.2 s; it is only 1.2 times 50 s; there is no record for the third.
        assert_eq!(hang_tests(log, &m), vec!["slow::fast_one".to_string()]);
    }

    #[test]
    fn a_slow_test_that_printed_its_result_is_not_a_hang() {
        let log = "test a::t has been running for over 60 seconds\ntest a::t ... ok\n";
        assert!(hang_tests(log, &medians(&[("a::t", 10)])).is_empty());
    }

    #[test]
    fn a_pick_group_names_its_units() {
        let us = units();
        assert_eq!(group_units(&us, "-p b").map(|v| v.len()), Some(2));
        assert_eq!(
            group_units(&us, "-p a --lib --doc").map(|v| v.len()),
            Some(2)
        );
        assert_eq!(group_units(&us, "-p a").map(|v| v.len()), Some(4));
        assert!(group_units(&us, "-p a --test three").is_none());
    }

    #[test]
    fn the_hang_gets_the_last_shard_to_itself() {
        let lists = vec![g(&["a", "h"]), g(&["b"]), g(&["c", "d"])];
        let out = isolate(lists, &g(&["h"]));
        assert_eq!(out, vec![g(&["a"]), g(&["b", "c", "d"]), g(&["h"])]);
        assert_eq!(
            isolate(vec![g(&["a", "h"])], &g(&["h"])),
            vec![g(&["a", "h"])]
        );
        assert_eq!(
            isolate(vec![g(&["a"]), g(&["b"])], &[]),
            vec![g(&["a"]), g(&["b"])]
        );
    }
}
