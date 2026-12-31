// SPDX-License-Identifier: GPL-3.0-or-later

//! The base check before the cause hunt (#3568, decision 3593).
//!
//! A red that reproduced after triage and that the known-red ledger does not hold is run at the
//! batch's base first, those tests alone. One that is red there the same way goes into the shared
//! ledger with one fix task and is excused, so this batch and the next ones do not search for
//! it. Only what is left starts the cause hunt, with its base verdict recorded.
//!
//! Only a commit the base branch holds can be the base (#4902). At the unlanded tree of the
//! batch ahead a red is still excused for this batch's members, and nothing is kept of it.
//!
//! The run itself is `Runner`'s (`landing.rs`); here is what its report says and what is done
//! with it.

use crate::basecheck::{self, Seen};
use crate::batch_red_tests::Report;
use crate::daemon::Daemon;
use crate::landing_triage::{Errors, Named};
use mason_core::ProjectId;
use std::collections::BTreeMap;
use std::sync::Arc;

/// What a test showed at the base.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reading {
    /// Red at the base: suite to `(test, first failure line there)`.
    pub red: Errors,
    /// The error the ledger records for each of `red`, in the verdict's own form.
    pub recorded: Errors,
    /// Green there, or no such test there.
    pub green: Named,
}

fn same_test(a: &str, b: &str) -> bool {
    a == b || (crate::suites::is_script_id(a) && crate::suites::exit_id(b) == a)
}

impl Reading {
    /// Take what a run at the base judged of `asked`. A test the run said nothing of (the
    /// runner was lost, the run was cut, the build failed) stays unread.
    pub fn take(&mut self, asked: &Named, report: &Report) {
        for (suite, tests) in asked {
            for test in tests {
                let red = report
                    .reds
                    .iter()
                    .find(|r| &r.suite == suite && same_test(test, &r.name));
                let has = |named: &Named| {
                    named
                        .get(suite)
                        .is_some_and(|n| n.iter().any(|n| same_test(test, n)))
                };
                if let Some(r) = red {
                    let error = report
                        .errors
                        .get(suite)
                        .and_then(|e| e.iter().find(|(n, _)| same_test(test, n)))
                        .map_or_else(String::new, |(_, e)| e.clone());
                    self.recorded
                        .entry(suite.clone())
                        .or_default()
                        .push((test.clone(), error));
                    self.red
                        .entry(suite.clone())
                        .or_default()
                        .push((test.clone(), r.first_failure_line.clone()));
                } else if has(&report.passes) || has(&report.absent) {
                    self.green
                        .entry(suite.clone())
                        .or_default()
                        .push(test.clone());
                }
            }
        }
    }

    /// The tests of `asked` that no run has judged yet.
    pub fn unread(&self, asked: &Named) -> Named {
        let mut out = Named::new();
        for (suite, tests) in asked {
            let left: Vec<String> = tests
                .iter()
                .filter(|t| {
                    !self
                        .red
                        .get(suite)
                        .is_some_and(|r| r.iter().any(|(n, _)| n == *t))
                        && !self.green.get(suite).is_some_and(|g| g.contains(t))
                })
                .cloned()
                .collect();
            if !left.is_empty() {
                out.insert(suite.clone(), left);
            }
        }
        out
    }
}

/// The reproduced reds the ledger does not hold: in `real` and still red when rerun alone. A
/// test that passed alone and was red only with its binary is not reproduced by running it alone.
pub(crate) fn unexplained(real: &Named, still_red: &Named) -> Named {
    real.iter()
        .filter_map(|(suite, tests)| {
            let again = still_red.get(suite)?;
            let both: Vec<String> = tests
                .iter()
                .filter(|t| again.contains(t))
                .cloned()
                .collect();
            (!both.is_empty()).then(|| (suite.clone(), both))
        })
        .collect()
}

/// Where the batch's red and the base's red are compared and what each came to.
#[derive(Clone, Debug, Default)]
pub(crate) struct Outcome {
    /// Red at the base the same way, ledgered: `(test, fix)` by suite. Not the batch's.
    pub excused: BTreeMap<String, Vec<(String, Option<String>)>>,
    /// Red at the base another way: the batch's.
    pub different: Named,
    pub green: Named,
    pub unknown: Named,
    /// Set when the base is not the base branch's: the batch ahead whose tree it is, in words.
    pub unlanded: Option<String>,
}

impl Outcome {
    /// The line for the batch note.
    pub fn note(&self) -> String {
        let list = |n: &Named| n.values().flatten().cloned().collect::<Vec<_>>().join(", ");
        let mut parts = vec![];
        for (test, fix) in self.excused.values().flatten() {
            parts.push(match (&self.unlanded, fix) {
                (Some(ahead), _) => format!(
                    "base: red for {test} at the unlanded tree of {ahead}, not the base \
                     branch's (no known-red entry, no fix task)"
                ),
                (None, Some(f)) => format!("base: red for {test} (fix: {f})"),
                (None, None) => format!("base: red for {test} (no fix is tracked)"),
            });
        }
        if !self.different.is_empty() {
            parts.push(format!(
                "base: red with another error for {}",
                list(&self.different)
            ));
        }
        if !self.green.is_empty() {
            parts.push(format!("base: green for {}", list(&self.green)));
        }
        if !self.unknown.is_empty() {
            parts.push(format!("base: unknown for {}", list(&self.unknown)));
        }
        parts.join("; ")
    }
}

/// `None` when the base branch of `project` holds `base`. Else `base` is the unlanded tree of the
/// batch ahead ([`basecheck::off_base`]), and this names that batch: a red there is never the
/// base branch's.
pub(crate) fn unlanded_base(
    d: &Daemon,
    project: ProjectId,
    project_name: &str,
    base: &str,
) -> Option<String> {
    basecheck::off_base(d, project, base).then(|| {
        d.store
            .batches(Some(project_name), 50)
            .unwrap_or_default()
            .into_iter()
            .find(|b| b.head == base)
            .map_or_else(
                || "the batch ahead".to_string(),
                |b| format!("batch #{} ahead", b.id),
            )
    })
}

/// What a base check is about.
pub(crate) struct Checked<'a> {
    pub project: ProjectId,
    pub project_name: &'a str,
    pub base: &'a str,
    /// The batch's members: a test whose fix is one of them is not excused, or the fix would
    /// land without having fixed it.
    pub members: &'a [u64],
}

/// Judge `asked` by `reading`: what is red at the base with the batch's own first error (in
/// `batch`) goes into the ledger with one fix task per test and is excused. Where the base is
/// not the base branch's it is excused only: no ledger entry, flaky row or fix task.
pub(crate) fn settle(
    d: &Arc<Daemon>,
    c: &Checked,
    asked: &Named,
    reading: &Reading,
    batch: &Errors,
) -> Outcome {
    let mut out = Outcome {
        green: reading.green.clone(),
        unknown: reading.unread(asked),
        unlanded: unlanded_base(d, c.project, c.project_name, c.base),
        ..Default::default()
    };
    let normal = |e: &str| mason_testing::basered::normalise(e);
    for (suite, reds) in &reading.red {
        let was = batch.get(suite).map(Vec::as_slice).unwrap_or_default();
        let (same, other): (Vec<_>, Vec<_>) = reds.iter().partition(|(test, error)| {
            let mine = was
                .iter()
                .find(|(n, _)| same_test(test, n))
                .map_or("", |(_, e)| e.as_str());
            normal(mine) == normal(error)
        });
        if !other.is_empty() {
            out.different.insert(
                suite.clone(),
                other.iter().map(|(t, _)| t.clone()).collect(),
            );
        }
        if same.is_empty() {
            continue;
        }
        let tests: Vec<String> = same.iter().map(|(t, _)| t.clone()).collect();
        if out.unlanded.is_some() {
            out.excused
                .entry(suite.clone())
                .or_default()
                .extend(tests.into_iter().map(|t| (t, None)));
            continue;
        }
        let errors: Vec<(String, String)> = reading
            .recorded
            .get(suite)
            .into_iter()
            .flatten()
            .filter(|(t, _)| tests.contains(t))
            .cloned()
            .collect();
        let tail = same
            .iter()
            .map(|(t, e)| format!("{t}: FAILED {e}"))
            .collect::<Vec<_>>()
            .join("\n");
        let alone = crate::suites::red_alone::sift(
            d,
            &crate::suites::red_alone::Red {
                project: c.project,
                commit: c.base,
                suite,
                tests: &tests,
                printed: &tail,
                held: true,
                command: None,
                build: None,
            },
        );
        // Flaky at the base: not the batch's, and nothing is filed for it (#4448).
        for test in &alone.passed {
            out.excused
                .entry(suite.clone())
                .or_default()
                .push((test.clone(), None));
        }
        let tests = alone.standing(&tests);
        if tests.is_empty() {
            continue;
        }
        let fixes = basecheck::record_red_with_errors(
            d,
            suite,
            &Seen {
                project: c.project,
                project_name: c.project_name,
                task: 0,
                step: suite,
                base: c.base,
                cmd: &format!(
                    "the suite `{suite}` on these tests alone: {}",
                    tests.join(" ")
                ),
                log_tail: &tail,
                run: None,
                follows: None,
            },
            &tests,
            &errors,
        );
        let ledger = d.store.ledger().unwrap_or_default();
        for test in tests {
            let held = ledger.iter().any(|r| &r.suite == suite && r.test == test);
            let fix = fixes
                .iter()
                .find(|(t, _)| *t == test)
                .and_then(|(_, f)| f.clone());
            let own = matches!(&fix, Some(basecheck::Fix::Task(n)) if c.members.contains(n));
            if held && !own {
                out.excused
                    .entry(suite.clone())
                    .or_default()
                    .push((test, fix.map(|f| f.text())));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_landing::git;

    /// The batch ahead has not landed, so what is red at its tree is excused and nothing else:
    /// nothing is ledgered, filed or kept for another batch to compare with (#4902).
    #[test]
    fn an_unlanded_base_is_excused_and_nothing_is_kept_of_it() {
        git::keep_global_config();
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| git::run(&repo, args).unwrap();
        let commit = |m: &str| {
            run(&[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                m,
            ]);
            git::rev_parse(&repo, "HEAD").unwrap()
        };
        run(&["init", "-q", "-b", "main"]);
        commit("landed");
        run(&["checkout", "-q", "--detach"]);
        let unlanded = commit("the batch ahead");
        run(&["checkout", "-q", "main"]);
        let projects = root.path().join("c").join("projects");
        std::fs::create_dir_all(&projects).unwrap();
        std::fs::write(
            projects.join("p.toml"),
            format!(
                "path = \"{}\"\nbase = \"main\"\ntest = \"true\"\n",
                repo.display()
            ),
        )
        .unwrap();
        let d = Daemon::start(crate::config::DaemonConfig::new(
            root.path().join("d"),
            root.path().join("c"),
            "/usr/bin/false".into(),
            "/usr/bin/false".into(),
        ))
        .unwrap();
        let project = d.project_id_by_name("p").unwrap();
        let ahead = d.store.add_batch("p", "1", 1).unwrap();
        d.store
            .set_batch(ahead, "verifying", "", "", "", &unlanded, false, 2)
            .unwrap();

        let named: Named = [("s".to_string(), vec!["known_red".to_string()])].into();
        let errors: Errors = [(
            "s".to_string(),
            vec![("known_red".to_string(), "boom".to_string())],
        )]
        .into();
        let reading = Reading {
            red: errors.clone(),
            recorded: errors.clone(),
            green: Named::new(),
        };
        let checked = Checked {
            project,
            project_name: "p",
            base: &unlanded,
            members: &[2],
        };
        let out = settle(&d, &checked, &named, &reading, &errors);
        assert_eq!(out.excused["s"], vec![("known_red".to_string(), None)]);
        let said = format!("batch #{ahead} ahead");
        assert!(out.note().contains(&said), "{}", out.note());

        let batch = crate::cross_batch_red::Batch {
            project,
            project_name: "p",
            id: ahead + 1,
            base: &unlanded,
            members: &[2],
            repo: &repo,
        };
        let found = crate::cross_batch_red::settle(&d, &batch, &named, &errors, &errors);
        assert!(found.excused.is_empty(), "{found:?}");
        assert!(found.notes.join(" ").contains(&said), "{found:?}");
        assert!(crate::cross_batch_red::sightings(&d.store, "p").is_empty());

        assert!(d.store.ledger().unwrap().is_empty());
        assert!(d.store.base_flaky_since(0).unwrap().is_empty());
        assert!(d.world().unwrap().tasks.is_empty());
    }
}
