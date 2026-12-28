// SPDX-License-Identifier: GPL-3.0-or-later

//! A project's test groups in the daemon (`docs/test-groups.md`): each measured test's group is
//! kept in the store, sorted again after each recorded run, and afresh when the project's group
//! names or borders change. The pure rules are `mason_core::test_groups`.
//!
//! Names in `test_times` are bare libtest names, so tests of the same name in two crates of one
//! suite share a time, and with it a group.
//!
//! A suite that has no recorded time for any test is not grouped: nothing of it is left out and
//! none of its reds is a warning. A store error answers the same way, so it never drops a test
//! or turns a red into a warning.

use crate::daemon::{now_ms, Daemon};
use mason_core::test_groups::{Groups, OnRed, Step};
use mason_store::TestGroupRow;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Mutex;

/// Tests with no record for this long are not counted: renamed and deleted tests linger.
const FRESH_MS: u64 = 14 * 86_400_000;

/// Sorting reads rows and writes them back, so two sorts must not overlap. Its own lock: the
/// store is only held for each query.
static SORTING: Mutex<()> = Mutex::new(());

/// The groups of a project, or `None` when it has none (or there is no such project).
pub fn groups_of(d: &Daemon, project: &str) -> Option<Groups> {
    let pid = d.project_id_by_name(project)?;
    d.project(pid)?.test_groups.clone()
}

/// Bring the stored groups in line with the project's settings: sort every suite afresh when the
/// names or borders changed, and forget them all when the project has no groups.
pub fn sync(d: &Daemon, project: &str) {
    match groups_of(d, project) {
        Some(g) => ensure(d, project, &g),
        None => {
            let _one = SORTING.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(e) = d.store.clear_test_groups(project) {
                tracing::warn!("test groups of {project}: {e}");
            }
        }
    }
}

fn ensure(d: &Daemon, project: &str, groups: &Groups) {
    let borders = groups.borders();
    let sorted =
        || matches!(d.store.test_group_borders(project), Ok(Some(b)) if b == borders.as_str());
    if sorted() {
        return;
    }
    let _one = SORTING.lock().unwrap_or_else(|e| e.into_inner());
    if sorted() {
        return;
    }
    let done = d.store.timed_suites(project).and_then(|suites| {
        for s in suites {
            sort_suite(d, groups, project, &s, true, &[])?;
        }
        d.store.set_test_group_borders(project, &borders)
    });
    if let Err(e) = done {
        tracing::warn!("test groups of {project}: {e}");
    }
}

/// After a run's times were recorded: sort that suite's tests. `untimed` are the tests the run
/// ran that recorded no time.
pub fn refresh(d: &Daemon, project: &str, suite: &str, untimed: &[String]) {
    let Some(groups) = groups_of(d, project) else {
        return;
    };
    ensure(d, project, &groups);
    let _one = SORTING.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = sort_suite(d, &groups, project, suite, false, untimed) {
        tracing::warn!("test groups of {project}/{suite}: {e}");
    }
}

/// `fresh` ignores the group a test is in (a border moved).
fn sort_suite(
    d: &Daemon,
    groups: &Groups,
    project: &str,
    suite: &str,
    fresh: bool,
    untimed: &[String],
) -> Result<(), mason_store::StoreError> {
    if suite.ends_with("~ledger") {
        return Ok(());
    }
    let means = d.store.test_means(project, suite)?;
    if means.is_empty() {
        return Ok(());
    }
    let now = now_ms();
    let mut old: HashMap<String, TestGroupRow> = d
        .store
        .test_group_rows(project, Some(suite))?
        .into_iter()
        .map(|r| (r.test.clone(), r))
        .collect();
    let mut changed = vec![];
    let mut put = |was: Option<TestGroupRow>, new: TestGroupRow| {
        if was.as_ref() != Some(&new) {
            changed.push(new);
        }
    };
    let mut timed = BTreeSet::new();
    for (test, mean, at) in means {
        let was = old.remove(&test);
        let prev = was.as_ref().map(|r| r.group.as_str()).filter(|_| !fresh);
        let Some(group) = groups.assign(prev, Some(mean)) else {
            continue;
        };
        let since_ms = was
            .as_ref()
            .filter(|r| r.group == group.name)
            .map_or(now, |r| r.since_ms);
        timed.insert(test.clone());
        let new = TestGroupRow {
            suite: suite.to_string(),
            test,
            group: group.name.clone(),
            mean_ms: Some(mean),
            since_ms,
            seen_ms: at,
        };
        put(was, new);
    }
    for test in untimed.iter().collect::<BTreeSet<_>>() {
        if timed.contains(test) {
            continue;
        }
        let was = old.remove(test).filter(|r| r.mean_ms.is_none());
        let new = TestGroupRow {
            suite: suite.to_string(),
            test: test.clone(),
            group: String::new(),
            mean_ms: None,
            since_ms: was.as_ref().map_or(now, |r| r.since_ms),
            seen_ms: now,
        };
        put(was, new);
    }
    // What is left has no kept time: unmeasured ones stay while they are still being run.
    let gone = old
        .into_values()
        .filter(|r| r.mean_ms.is_some() || r.seen_ms + FRESH_MS < now)
        .map(|r| r.test)
        .collect();
    d.store.write_test_groups(project, suite, changed, gone)
}

/// The measured tests of a suite and the group of each; empty when the suite is not grouped.
fn grouped(d: &Daemon, groups: &Groups, project: &str, suite: &str) -> HashMap<String, String> {
    ensure(d, project, groups);
    d.store
        .test_group_rows(project, Some(suite))
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.mean_ms.is_some())
        .map(|r| (r.test, r.group))
        .collect()
}

/// Which of `names` the groups leave out of `step`, in the order given: measured tests whose
/// group does not run in it, and, for `develop` only, unmeasured ones.
pub fn left_out(
    d: &Daemon,
    project: &str,
    suite: &str,
    names: &[String],
    step: Step,
) -> Vec<String> {
    left_out_in(d, project, &[suite], names, step)
        .into_iter()
        .map(|(n, _)| n)
        .collect()
}

/// [`left_out`] with the group of each (`None`: unmeasured), for a suite whose times may be
/// recorded under other suites: of `suites`, the first that holds a test names its group.
pub fn left_out_in(
    d: &Daemon,
    project: &str,
    suites: &[&str],
    names: &[String],
    step: Step,
) -> Vec<(String, Option<String>)> {
    let Some(groups) = groups_of(d, project) else {
        return vec![];
    };
    if !groups.filters(step) {
        return vec![];
    }
    let mut of: HashMap<String, String> = HashMap::new();
    for suite in suites {
        for (test, group) in grouped(d, &groups, project, suite) {
            of.entry(test).or_insert(group);
        }
    }
    if of.is_empty() {
        return vec![];
    }
    names
        .iter()
        .filter_map(|n| match of.get(n.as_str()).and_then(|g| groups.get(g)) {
            Some(g) => (!g.steps.contains(&step)).then(|| (n.clone(), Some(g.name.clone()))),
            None => (step == Step::Develop).then(|| (n.clone(), None)),
        })
        .collect()
}

/// The tests of `names` whose red is only a warning: measured and in a `warn` group.
pub fn warn_names(d: &Daemon, project: &str, suite: &str, names: &[String]) -> BTreeSet<String> {
    let Some(groups) = groups_of(d, project) else {
        return BTreeSet::new();
    };
    if names.is_empty() || groups.all().iter().all(|g| g.on_red != OnRed::Warn) {
        return BTreeSet::new();
    }
    let of = grouped(d, &groups, project, suite);
    names
        .iter()
        .filter(|n| {
            of.get(n.as_str())
                .and_then(|g| groups.get(g))
                .is_some_and(|g| g.on_red == OnRed::Warn)
        })
        .cloned()
        .collect()
}

/// Whether a red of exactly these tests is only a warning: there is at least one, and every one
/// is measured and in a `warn` group.
pub fn all_warn(d: &Daemon, project: &str, suite: &str, names: &[String]) -> bool {
    let warn = warn_names(d, project, suite, names);
    !names.is_empty() && names.iter().all(|n| warn.contains(n))
}

/// Whether the project has any `warn` group at all.
pub fn any_warn(d: &Daemon, project: &str) -> bool {
    groups_of(d, project).is_some_and(|g| g.all().iter().any(|g| g.on_red == OnRed::Warn))
}

/// The tests of one group in one suite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupTime {
    pub group: String,
    pub suite: String,
    pub tests: usize,
    /// The sum of the tests' mean times.
    pub total_ms: u64,
    /// The sum over the suite's runners, never less than the longest test.
    pub wall_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// In group order, then by suite; only groups that hold a test.
    pub times: Vec<GroupTime>,
    /// Tests that ran in the last 14 days and recorded no time.
    pub unmeasured: usize,
}

impl Summary {
    pub fn to_json(&self) -> Value {
        json!({
            "times": self.times.iter().map(|t| json!({
                "group": t.group, "suite": t.suite, "tests": t.tests,
                "total_ms": t.total_ms, "wall_ms": t.wall_ms,
            })).collect::<Vec<_>>(),
            "unmeasured": self.unmeasured,
        })
    }
}

/// How many tests and how much time each group holds; `None` when the project has no groups.
pub fn summary(d: &Daemon, project: &str) -> Option<Summary> {
    let groups = groups_of(d, project)?;
    ensure(d, project, &groups);
    let now = now_ms();
    let mut out = Summary::default();
    // (suite, group) -> (tests, total, longest)
    let mut by: BTreeMap<(String, String), (usize, f64, f64)> = BTreeMap::new();
    for r in d.store.test_group_rows(project, None).unwrap_or_default() {
        if r.seen_ms + FRESH_MS < now {
            continue;
        }
        match r.mean_ms {
            None => out.unmeasured += 1,
            Some(ms) => {
                let e = by.entry((r.suite, r.group)).or_default();
                e.0 += 1;
                e.1 += ms;
                e.2 = e.2.max(ms);
            }
        }
    }
    let def = d.project_id_by_name(project).map(|p| d.current_def(p));
    for g in groups.all() {
        for ((suite, group), (tests, total, longest)) in &by {
            if *group != g.name {
                continue;
            }
            let runners = def
                .as_ref()
                .and_then(|def| def.testing.suite(suite))
                .map_or(1, |s| s.shards.max(1));
            out.times.push(GroupTime {
                group: group.clone(),
                suite: suite.clone(),
                tests: *tests,
                total_ms: total.round() as u64,
                wall_ms: (total / f64::from(runners)).max(*longest).round() as u64,
            });
        }
    }
    Some(out)
}

/// The groups and their summary, as the settings route answers them; `null` without groups.
pub fn to_json(d: &Daemon, project: &str) -> Value {
    let (Some(groups), Some(summary)) = (groups_of(d, project), summary(d, project)) else {
        return Value::Null;
    };
    json!({
        "groups": groups.all().iter().map(|g| json!({
            "name": g.name,
            "up_to_s": g.up_to_ms.map(|ms| ms as f64 / 1000.0),
            "steps": g.steps.iter().map(|s| s.name()).collect::<Vec<_>>(),
            "on_red": g.on_red.name(),
        })).collect::<Vec<_>>(),
        "summary": summary.to_json(),
    })
}
