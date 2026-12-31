// SPDX-License-Identifier: GPL-3.0-or-later

//! What the landing views say of the base branch's known red set (#3572): a line per project for
//! the tests that are red, one for the flaky tests (decision 4575) and one for the fixed tests
//! still being confirmed (#4728), and for each red of a batch what is known of the base. Display
//! only: no landing verdict reads anything from here.

use crate::autoquarantine::{self, PROBATION_PASSES};
use crate::daemon::{now_ms, Daemon};
use crate::knownred::{self, Known};
use mason_core::{ProjectId, TaskId};
use mason_protocol::{FlakyTest, FlakyTests, RedTest};
use mason_store::LedgerRow;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// One test known red on the base.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct KnownTest {
    pub suite: String,
    pub test: String,
    /// The base commit it was first seen red at; empty when none was recorded (a quarantine).
    pub first_base: String,
    /// The fix task or the quarantine's reason.
    pub fix: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DevelopRed {
    pub branch: String,
    /// The base branch's tip; empty when it could not be read.
    pub tip: String,
    pub tests: Vec<KnownTest>,
}

/// A fixed test whose automatic quarantine is on probation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ConfirmingTest {
    pub suite: String,
    pub test: String,
    /// The quarantine's reason, without its probation mark.
    pub fix: String,
    /// The green runs counted so far.
    pub passes: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DevelopConfirming {
    pub branch: String,
    pub tests: Vec<ConfirmingTest>,
}

/// The base branch's known set, split by what still needs work: what is red, what is flaky and
/// what is fixed and being confirmed.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DevelopKnown {
    pub red: Option<DevelopRed>,
    pub flaky: Option<FlakyTests>,
    pub confirming: Option<DevelopConfirming>,
}

/// "4 flaky tests being fixed on develop (#7, #9)", and the tests with no open fix task counted
/// apart. It says nothing of whether the base is green.
pub(crate) fn flaky_line(branch: &str, tests: &[FlakyTest]) -> String {
    let fixes: BTreeSet<u64> = tests
        .iter()
        .map(|t| t.fix_task)
        .filter(|n| *n != 0)
        .collect();
    let fixing = tests.iter().filter(|t| t.fix_task != 0).count();
    let s = |n: usize| if n == 1 { "" } else { "s" };
    let mut parts = vec![];
    if fixing > 0 {
        let list: Vec<String> = fixes.iter().map(|n| format!("#{n}")).collect();
        parts.push(format!(
            "{fixing} flaky test{} being fixed on {branch} ({})",
            s(fixing),
            list.join(", ")
        ));
    }
    let loose = tests.len() - fixing;
    if loose > 0 {
        parts.push(format!(
            "{loose} flaky test{} on {branch} {} no fix task",
            s(loose),
            if loose == 1 { "has" } else { "have" }
        ));
    }
    parts.join("; ")
}

pub(crate) fn flaky_json(f: &FlakyTests) -> Value {
    json!({
        "line": f.line,
        "tests": f.tests.iter().map(|t| json!({
            "suite": t.suite, "test": t.test, "flakes": t.flakes,
            "last_seen_ms": t.last_seen_ms, "fix_task": t.fix_task, "fix_state": t.fix_state,
            "cause": t.cause, "by_person": t.by_person,
        })).collect::<Vec<_>>(),
    })
}

impl DevelopConfirming {
    /// "2 fixed tests being confirmed on develop (#7 17/20, #9 1/20)".
    pub fn line(&self) -> String {
        let mut each: Vec<(u64, u32)> = self
            .tests
            .iter()
            .map(|t| (fix_number(&t.fix).unwrap_or(u64::MAX), t.passes))
            .collect();
        each.sort_unstable();
        let each: Vec<String> = each
            .iter()
            .map(|&(fix, passes)| match fix {
                u64::MAX => format!("untracked {passes}/{PROBATION_PASSES}"),
                n => format!("#{n} {passes}/{PROBATION_PASSES}"),
            })
            .collect();
        let n = self.tests.len();
        format!(
            "{n} fixed test{} being confirmed on {} ({})",
            if n == 1 { "" } else { "s" },
            self.branch,
            each.join(", ")
        )
    }

    pub fn json(&self) -> Value {
        json!({
            "line": self.line(),
            "tests": self.tests.iter().map(|t| json!({
                "suite": t.suite, "test": t.test, "fix": t.fix,
                "passes": t.passes, "needed": PROBATION_PASSES,
            })).collect::<Vec<_>>(),
        })
    }
}

/// The task a ledger entry's fix text names (`task #12`).
fn fix_number(fix: &str) -> Option<u64> {
    let rest = &fix[fix.find("task #")? + "task #".len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

impl DevelopRed {
    /// "develop red at 0123456789: 2 tests (fix #7, #9)".
    pub fn line(&self) -> String {
        let fixes: BTreeSet<u64> = self
            .tests
            .iter()
            .filter_map(|t| fix_number(t.fix.as_deref()?))
            .collect();
        let fixes = if fixes.is_empty() {
            "no fix is tracked".to_string()
        } else {
            let list: Vec<String> = fixes.iter().map(|n| format!("#{n}")).collect();
            format!("fix {}", list.join(", "))
        };
        let n = self.tests.len();
        let tip = match self.tip.get(..10) {
            Some(t) => t,
            None if self.tip.is_empty() => "an unknown commit",
            None => &self.tip,
        };
        format!(
            "{} red at {tip}: {n} test{} ({fixes})",
            self.branch,
            if n == 1 { "" } else { "s" }
        )
    }

    pub fn json(&self) -> Value {
        json!({
            "line": self.line(),
            "tip": self.tip,
            "tests": self.tests.iter().map(|t| json!({
                "suite": t.suite, "test": t.test, "first_base": t.first_base, "fix": t.fix,
            })).collect::<Vec<_>>(),
        })
    }
}

/// True when the ledger entry counts for this project: by the project it was seen in, else by its
/// fix task's, else by the project's definition holding its suite (a quarantine names neither).
pub(crate) fn belongs(
    d: &Daemon,
    w: &mason_engine::World,
    pid: ProjectId,
    name: &str,
    r: &LedgerRow,
) -> bool {
    if !r.project.is_empty() {
        return r.project == name;
    }
    if let Some(t) = r.fix_task.and_then(|n| w.tasks.get(&TaskId(n))) {
        return t.project == pid;
    }
    let suite = crate::baselift::base_suite(&r.suite);
    d.current_def(pid)
        .testing
        .suites
        .iter()
        .any(|s| s.name == suite)
}

/// The passes counted when `r` is an automatic quarantine on probation.
fn probation_passes(r: &LedgerRow) -> Option<u32> {
    if r.source == "base" || r.owner != autoquarantine::OWNER {
        return None;
    }
    autoquarantine::probation_of(&r.reason)
}

/// The known set of one project: the tests that are red, the flaky ones with the rows that hold
/// them, and the fixed ones being confirmed.
#[derive(Default)]
struct Split<'a> {
    red: Vec<KnownTest>,
    flaky: Vec<(&'a str, &'a str, Vec<&'a LedgerRow>)>,
    confirming: Vec<ConfirmingTest>,
}

/// Split the unexpired ledger `rows` of one project. A test with a row of the base is red, also
/// when it is quarantined as well. Of those held only by quarantines, the automatic ones on
/// probation are being confirmed and the rest are flaky. The rows of one test are merged as
/// [`knownred::known_at_time`] merges them.
fn split(rows: &[LedgerRow]) -> Split<'_> {
    let mut held: BTreeMap<(&str, &str), Vec<&LedgerRow>> = BTreeMap::new();
    for r in rows {
        if matches!(r.source.as_str(), "owner" | "flaky" | "base") {
            let suite = r.suite.strip_suffix("~ledger").unwrap_or(&r.suite);
            held.entry((suite, &r.test)).or_default().push(r);
        }
    }
    let mut out = Split::default();
    for ((suite, test), mut rows) in held {
        // The base's row first (its fix task is the one for the red), the suite's own name
        // before `~ledger`.
        rows.sort_by_key(|r| (r.source != "base", r.suite != suite));
        let fix = rows.iter().find_map(|r| match r.source.as_str() {
            "base" => r.fix_task.map(|n| format!("task #{n}")),
            _ => Some(r.reason.clone()).filter(|x| !x.trim().is_empty()),
        });
        if rows.iter().any(|r| r.source == "base") {
            out.red.push(KnownTest {
                suite: suite.to_string(),
                test: test.to_string(),
                first_base: rows
                    .iter()
                    .map(|r| r.first_base.clone())
                    .find(|b| !b.is_empty())
                    .unwrap_or_default(),
                fix,
            });
            continue;
        }
        let passes: Option<Vec<u32>> = rows.iter().map(|r| probation_passes(r)).collect();
        match passes.and_then(|p| p.into_iter().min()) {
            Some(passes) => out.confirming.push(ConfirmingTest {
                suite: suite.to_string(),
                test: test.to_string(),
                fix: autoquarantine::without_probation(&fix.unwrap_or_default()).to_string(),
                passes,
            }),
            None => out.flaky.push((suite, test, rows)),
        }
    }
    out
}

/// What the views say of each flaky test.
fn flaky_tests(
    d: &Daemon,
    w: &mason_engine::World,
    pid: ProjectId,
    held: &[(&str, &str, Vec<&LedgerRow>)],
    now: u64,
) -> Vec<FlakyTest> {
    let since = now.saturating_sub(autoquarantine::WINDOW_DAYS * 86_400_000);
    let by_task = d.store.flaky_tasks_since(since).unwrap_or_default();
    let at_base = d.store.base_flaky_since(since).unwrap_or_default();
    let seen = d.store.flaky_since(since).unwrap_or_default();
    held.iter()
        .map(|(suite, test, rows)| {
            let tasks: BTreeSet<u64> = by_task
                .iter()
                .filter(|r| r.0 == *suite && r.1 == *test)
                .map(|r| r.2)
                .collect();
            let commits: BTreeSet<&str> = at_base
                .iter()
                .filter(|r| r.0 == *suite && r.1 == *test)
                .map(|r| r.2.as_str())
                .collect();
            let last_seen_ms = seen
                .iter()
                .filter(|r| r.0 == *suite && r.1 == *test)
                .map(|r| r.2)
                .max()
                .unwrap_or_else(|| rows.iter().map(|r| r.last_seen_ms).max().unwrap_or(0));
            let named = rows.iter().find_map(|r| fix_number(&r.reason));
            let fix = autoquarantine::open_fix(w, pid, suite, test, named);
            FlakyTest {
                suite: suite.to_string(),
                test: test.to_string(),
                flakes: (tasks.len() + commits.len()) as u32,
                last_seen_ms,
                fix_task: fix.map_or(0, |t| t.id.0),
                fix_state: fix.map_or_else(String::new, |t| {
                    mason_store::state_name(t.state).to_string()
                }),
                cause: rows
                    .iter()
                    .filter_map(|r| d.store.quarantine_cause(&r.suite, &r.test).ok().flatten())
                    .find(|c| !c.is_empty())
                    .unwrap_or_else(|| "unknown".into()),
                by_person: rows.iter().any(|r| r.owner != autoquarantine::OWNER),
            }
        })
        .collect()
}

/// The known set of the project's base, from one read of the ledger.
pub(crate) fn develop_known(d: &Daemon, w: &mason_engine::World, pid: ProjectId) -> DevelopKnown {
    let projects = d.projects();
    let Some(p) = projects.get(&pid) else {
        return DevelopKnown::default();
    };
    let now = now_ms();
    let rows: Vec<LedgerRow> = d
        .store
        .ledger()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.expires_at > now && belongs(d, w, pid, &p.id, r))
        .collect();
    let Split {
        red,
        flaky,
        confirming,
    } = split(&rows);
    let flaky = (!flaky.is_empty()).then(|| {
        let tests = flaky_tests(d, w, pid, &flaky, now);
        FlakyTests {
            line: flaky_line(&p.base, &tests),
            tests,
        }
    });
    let red = (!red.is_empty()).then(|| {
        let base_ref = p.base_ref();
        let tip = crate::file_hold::read_ref(&p.path, &base_ref)
            .or_else(|| {
                mason_landing::git::run(&p.path, &["rev-parse", &base_ref])
                    .ok()
                    .map(|t| t.trim().to_string())
            })
            .unwrap_or_default();
        DevelopRed {
            branch: p.base.clone(),
            tip,
            tests: red,
        }
    });
    let confirming = (!confirming.is_empty()).then(|| DevelopConfirming {
        branch: p.base.clone(),
        tests: confirming,
    });
    DevelopKnown {
        red,
        flaky,
        confirming,
    }
}

fn same_test(known: &str, red: &str) -> bool {
    known == red || (crate::suites::is_script_id(known) && crate::suites::exit_id(red) == known)
}

fn ledger_words(k: &Known) -> String {
    match k.fix.as_deref() {
        Some(fix) => match fix_number(fix) {
            Some(n) => format!("red at the base (ledger, fix #{n})"),
            None => format!("red at the base (ledger, {fix})"),
        },
        None => "red at the base (ledger, no fix is tracked)".to_string(),
    }
}

/// Fill in `base_verdict` of each red of batch `batch`. What the batch itself saw at the base
/// comes first. The ledger and the other batches' reds are asked only for a `live` batch (and the
/// ledger for one it excused): what they hold now says nothing of a batch that ended before.
pub(crate) fn annotate(d: &Daemon, project: &str, batch: u64, live: bool, tests: &mut [RedTest]) {
    if tests.is_empty() {
        return;
    }
    let now = now_ms();
    let others = if live {
        crate::cross_batch_red::sightings(&d.store, project)
    } else {
        vec![]
    };
    for t in tests {
        let ledger = || {
            knownred::known_at_time(&d.store, &t.suite, now)
                .into_iter()
                .find(|k| same_test(&k.test, &t.name))
        };
        t.base_verdict = match t.base.as_str() {
            "green" => "green at the base".into(),
            "red_different" => "different failure at the base".into(),
            "red" => ledger().map_or_else(|| "red at the base".into(), |k| ledger_words(&k)),
            _ => match live.then(ledger).flatten() {
                Some(k) => ledger_words(&k),
                None => others
                    .iter()
                    .filter(|s| {
                        s.batch != batch
                            && s.suite == t.suite
                            && same_test(&s.test, &t.name)
                            && now.saturating_sub(s.at_ms) <= crate::cross_batch_red::WINDOW_MS
                    })
                    .map(|s| s.batch)
                    .max()
                    .map_or_else(
                        || "unknown at the base".into(),
                        |m| format!("known in another batch (#{m})"),
                    ),
            },
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_confirming_line_names_each_fix_with_its_passes_and_never_says_red() {
        let test = |fix: &str, passes| ConfirmingTest {
            fix: fix.into(),
            passes,
            ..Default::default()
        };
        let mut c = DevelopConfirming {
            branch: "develop".into(),
            tests: vec![
                test("auto: flaky in 3 tasks since 2026-12-01; task #9", 1),
                test("auto: flaky in 4 tasks since 2026-12-01; task #7", 17),
            ],
        };
        assert_eq!(
            c.line(),
            "2 fixed tests being confirmed on develop (#7 17/20, #9 1/20)"
        );
        assert!(!c.line().contains("red"));
        c.tests = vec![test("auto: flaky", 0)];
        assert_eq!(
            c.line(),
            "1 fixed test being confirmed on develop (untracked 0/20)"
        );
    }

    #[test]
    fn the_line_names_the_tip_the_count_and_each_fix_once() {
        let test = |fix: Option<&str>| KnownTest {
            fix: fix.map(String::from),
            ..Default::default()
        };
        let mut red = DevelopRed {
            branch: "develop".into(),
            tip: "0123456789abcdef".into(),
            tests: vec![
                test(Some("task #9")),
                test(Some("flake, task #7")),
                test(Some("task #9")),
            ],
        };
        assert_eq!(
            red.line(),
            "develop red at 0123456789: 3 tests (fix #7, #9)"
        );
        red.tests = vec![test(Some("mine"))];
        assert_eq!(
            red.line(),
            "develop red at 0123456789: 1 test (no fix is tracked)"
        );
    }
}
