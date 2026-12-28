// SPDX-License-Identifier: GPL-3.0-or-later

//! Observations for landing views. No landing verdict reads these records.

use mason_protocol::{RedTest, RedTestSplit, RedTestSuspect};
use mason_store::Store;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) type NamedTests = BTreeMap<String, Vec<String>>;

#[derive(Clone, Debug, Default)]
pub(crate) struct Report {
    pub reds: Vec<RedTest>,
    pub passes: NamedTests,
    /// By suite: the rerun's host and OS against the first red's, "same" or "other" (#3876).
    pub rerun_system: BTreeMap<String, String>,
    /// Tests a rerun asked for that the tree has none of: its filter selected nothing.
    pub absent: NamedTests,
    /// Each red's error as the verdict compares it and the known-red ledger records it:
    /// `(test, error)` by suite. Not the line shown in `reds`.
    pub errors: BTreeMap<String, Vec<(String, String)>>,
}

pub(crate) fn observed(
    suite: &str,
    name: &str,
    run: &str,
    host: Option<&str>,
    error: &str,
) -> RedTest {
    let line = error.lines().next().unwrap_or("").to_string();
    let location = line
        .split_whitespace()
        .find_map(file_line)
        .unwrap_or_default();
    let url = host
        .filter(|h| h.starts_with("ran on GitHub "))
        .and_then(|h| h.split_once(", run "))
        .and_then(|(_, url)| url.split([',', ' ']).next())
        .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
        .unwrap_or("");
    RedTest {
        suite: suite.into(),
        name: name.into(),
        first_failure_line: line,
        location,
        first_run: run.into(),
        first_run_url: url.into(),
        rerun: "not_rerun".into(),
        base: "not_run".into(),
        outcome: "unresolved".into(),
        ..Default::default()
    }
}

fn file_line(word: &str) -> Option<String> {
    let word = word.trim_matches(['[', ']', '(', ')', '\'', '"', ',', ':']);
    let (file, rest) = word.split_once(':')?;
    let line = rest.split(':').next()?;
    (file.contains('.') && !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()))
        .then(|| format!("{file}:{line}"))
}

pub(crate) fn read(store: &Store, batch: u64) -> Vec<RedTest> {
    decode(store.batch_red_tests(batch).unwrap_or_default())
}

fn decode(rows: Vec<String>) -> Vec<RedTest> {
    rows.into_iter()
        .filter_map(|row| serde_json::from_str(&row).ok())
        .collect()
}

fn edit(store: &Store, batch: u64, f: impl FnOnce(&mut Vec<RedTest>) + Send + 'static) {
    if let Err(error) = store.edit_batch_red_tests(batch, move |rows| {
        let mut tests = decode(rows);
        f(&mut tests);
        tests
            .into_iter()
            .filter_map(|t| {
                let detail = serde_json::to_string(&t).ok()?;
                Some((t.suite, t.name, detail))
            })
            .collect()
    }) {
        tracing::warn!(batch, %error, "could not store landing test evidence");
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Run {
    Round,
    Rerun,
    Split { index: u32, base: bool },
}

pub(crate) fn record(store: &Store, batch: u64, report: &Report, run: Run) {
    if report.reds.is_empty() && (matches!(run, Run::Round) || report.passes.is_empty()) {
        return;
    }
    let reds = report.reds.clone();
    let passes = match run {
        Run::Round => NamedTests::new(),
        _ => report.passes.clone(),
    };
    let systems = match run {
        Run::Rerun => report.rerun_system.clone(),
        _ => BTreeMap::new(),
    };
    edit(store, batch, move |tests| {
        let mut known: BTreeSet<_> = tests
            .iter()
            .map(|t| (t.suite.clone(), t.name.clone()))
            .collect();
        let mut red = BTreeMap::new();
        for seen in reds {
            let key = (seen.suite.clone(), seen.name.clone());
            if known.insert(key.clone()) {
                tests.push(seen.clone());
            }
            red.insert(key, seen);
        }
        for test in tests {
            let seen = red.get(&(test.suite.clone(), test.name.clone()));
            let passed = contains(&passes, test);
            if let Some(seen) = seen.filter(|t| !t.rerun_system.is_empty()) {
                test.rerun_system.clone_from(&seen.rerun_system);
            }
            if let Some(system) = systems
                .get(&test.suite)
                .filter(|_| seen.is_some() || passed)
            {
                test.rerun_system.clone_from(system);
            }
            match run {
                Run::Round | Run::Rerun => {
                    if let Some(seen) = seen {
                        if matches!(run, Run::Rerun) && test.first_run != seen.first_run {
                            test.rerun = "reproduced".into();
                        } else if seen.rerun != "not_rerun" {
                            test.rerun.clone_from(&seen.rerun);
                        }
                        if seen.base != "not_run" {
                            test.base.clone_from(&seen.base);
                        }
                        if test.outcome != "parked" {
                            test.outcome.clone_from(&seen.outcome);
                        }
                    } else if matches!(run, Run::Rerun) && passed && test.outcome == "unresolved" {
                        test.rerun = "passed".into();
                        test.outcome = "flaky".into();
                    }
                }
                Run::Split { index, base } => {
                    let reproduced = seen.is_some_and(|t| t.outcome != "flaky");
                    if seen.is_some() || passed {
                        test.reproduced_by.push(RedTestSplit {
                            split: index,
                            reproduced,
                        });
                        if base && test.base == "not_run" {
                            test.base = if reproduced {
                                "red"
                            } else if passed {
                                "green"
                            } else {
                                "not_run"
                            }
                            .into();
                        }
                    }
                }
            }
        }
    });
}

fn contains(names: &NamedTests, test: &RedTest) -> bool {
    names.get(&test.suite).is_some_and(|ns| {
        ns.iter().any(|n| {
            *n == test.name
                || (crate::suites::is_script_id(&test.name)
                    && crate::suites::exit_id(n) == test.name)
        })
    })
}

/// Record what the base check before the cause hunt read for `names`: `base` is "green",
/// "red" (excused: not the batch's) or "red_different".
pub(crate) fn based(store: &Store, batch: u64, names: &NamedTests, base: &'static str) {
    if names.is_empty() {
        return;
    }
    let names = names.clone();
    edit(store, batch, move |tests| {
        for test in tests.iter_mut().filter(|t| contains(&names, t)) {
            test.base = base.into();
            if base == "red" {
                test.outcome = "excused".into();
            }
        }
    });
}

/// Keep the actual candidates named by a rung, with the evidence that named them.
pub(crate) fn suspects(
    store: &Store,
    batch: u64,
    failing: &NamedTests,
    candidates: BTreeMap<String, Vec<RedTestSuspect>>,
) {
    if failing.is_empty() || candidates.is_empty() {
        return;
    }
    let failing = failing.clone();
    edit(store, batch, move |tests| {
        for test in tests.iter_mut().filter(|t| contains(&failing, t)) {
            for suspect in candidates.get(&test.suite).into_iter().flatten() {
                if !test.suspects.contains(suspect) {
                    test.suspects.push(suspect.clone());
                }
            }
        }
    });
}

pub(crate) fn park_alone(store: &Store, batch: u64, failing: &NamedTests, task: u64) {
    if failing.is_empty() {
        return;
    }
    let failing = failing.clone();
    edit(store, batch, move |tests| {
        for test in tests.iter_mut().filter(|t| contains(&failing, t)) {
            park(test, [task]);
        }
    });
}

/// The named tests are parked on `task`, the member that added them (blame by authorship).
pub(crate) fn park_authored(store: &Store, batch: u64, failing: &NamedTests, task: u64) {
    park_alone(store, batch, failing, task);
}

pub(crate) fn park_split(
    store: &Store,
    batch: u64,
    round: u64,
    groups: &[Vec<u64>],
    parked: &[u64],
) {
    if parked.is_empty() {
        return;
    }
    let splits: BTreeMap<_, _> = store
        .batch_splits(batch)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.round == round)
        .fold(BTreeMap::new(), |mut latest, mut split| {
            split.tasks.sort_unstable();
            latest.insert(split.tasks, (split.seq as u32, split.red));
            latest
        });
    let splits: BTreeMap<_, _> = groups
        .iter()
        .filter_map(|group| {
            let mut ids = group.clone();
            ids.sort_unstable();
            let &(index, red) = splits.get(&ids)?;
            red.then_some((index, ids))
        })
        .collect();
    let parked = parked.to_vec();
    edit(store, batch, move |tests| {
        for test in tests.iter_mut().filter(|t| t.outcome != "excused") {
            let proved: BTreeSet<_> = test
                .reproduced_by
                .iter()
                .filter(|s| s.reproduced)
                .filter_map(|s| splits.get(&s.split))
                .flatten()
                .filter(|t| parked.contains(t))
                .copied()
                .collect();
            if !proved.is_empty() {
                park(test, proved);
            }
        }
    });
}

fn park(test: &mut RedTest, ids: impl IntoIterator<Item = u64>) {
    test.outcome = "parked".into();
    test.parked_tasks.extend(ids);
    test.parked_tasks.sort_unstable();
    test.parked_tasks.dedup();
}

impl Report {
    pub(crate) fn retain_passes(&mut self, tests: &[RedTest]) {
        for (suite, passes) in &mut self.passes {
            passes.retain(|name| tests.iter().any(|t| &t.suite == suite && &t.name == name));
        }
        self.passes.retain(|_, names| !names.is_empty());
    }
}

pub(crate) fn rank_reason(
    ev: &mason_landing::plan::Evidence,
    diff: &mason_landing::plan::TaskDiff,
) -> String {
    let matching = |files: &BTreeSet<String>| {
        diff.files
            .iter()
            .filter(|path| {
                files.iter().any(|f| {
                    let f = f.trim_start_matches("./");
                    let p = path.trim_start_matches("./");
                    p == f || p.ends_with(&format!("/{f}")) || f.ends_with(&format!("/{p}"))
                })
            })
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut reasons = vec![];
    let named = matching(&ev.test_files);
    if !named.is_empty() {
        reasons.push(format!("changed files named by the failure: {named}"));
    }
    let covered = matching(&ev.covered_files);
    if !covered.is_empty() {
        reasons.push(format!(
            "changed files covered by the failing tests: {covered}"
        ));
    }
    let words: Vec<_> = ev
        .tokens
        .iter()
        .filter(|w| diff.added.contains(w.as_str()))
        .take(5)
        .map(String::as_str)
        .collect();
    if !words.is_empty() {
        reasons.push(format!(
            "added lines match the failure text ({})",
            words.join(", ")
        ));
    }
    reasons.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #3876: a pass of the rerun is stored with whether it ran where the red showed.
    #[test]
    fn a_rerun_pass_keeps_whether_it_ran_on_the_reds_system() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("t.db")).unwrap();
        let batch = store.add_batch("p", "1", 0).unwrap();
        let round = Report {
            reds: vec![observed("cargo", "flaky", "b1-r1", None, "boom")],
            ..Default::default()
        };
        record(&store, batch, &round, Run::Round);
        let rerun = Report {
            passes: [("cargo".to_string(), vec!["flaky".to_string()])].into(),
            rerun_system: [("cargo".to_string(), "other".to_string())].into(),
            ..Default::default()
        };
        record(&store, batch, &rerun, Run::Rerun);
        let tests = read(&store, batch);
        assert_eq!(
            (tests[0].rerun.as_str(), tests[0].rerun_system.as_str()),
            ("passed", "other"),
            "{tests:?}"
        );
    }
}
