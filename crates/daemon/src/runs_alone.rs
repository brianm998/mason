// SPDX-License-Identifier: GPL-3.0-or-later

//! Tests that are flaky under load run one at a time, after the parallel pass (decision 4786).
//!
//! A test that reaches the flaky threshold ([`crate::autoquarantine::consider_at`]) in a cargo
//! suite goes on its project's "runs alone" list instead of into quarantine. A run of that suite
//! leaves it out of the parallel pass and runs it afterwards with `--test-threads=1`
//! (`MASON_SERIAL_TESTS`, read by scripts/test-shard.py and scripts/nextest-run.py). It still
//! decides the run. The nightly run keeps it in its parallel pass, as the probe that takes it off
//! the list after [`PROBATION_PASSES`] passes.
//!
//! The list is kept in the store's `meta` table, one value for each project. So is the record of
//! the tests that also failed when run alone, which are the only ones landing files a task for.

use crate::autoquarantine::{PROBATION_PASSES, WINDOW_DAYS};
use crate::daemon::Daemon;
use mason_core::*;
use mason_store::Store;
use mason_testing::Suite;
use serde_json::{json, Map, Value};
use std::sync::Arc;

const DAY_MS: u64 = 86_400_000;

/// The names a suite run reads the list from.
pub const SERIAL_ENV: &str = "MASON_SERIAL_TESTS";

/// The title of the weekly task.
pub const WEEKLY_TITLE: &str = "Most-sighted flaky tests: find the shared cause";

/// How many tests the weekly task names.
const WEEKLY_TOP: usize = 5;

/// One test on the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub suite: String,
    pub test: String,
    pub since_ms: u64,
    /// Green parallel passes of the nightly run since it was listed or last flaked.
    pub passes: u32,
}

fn list_key(project: &str) -> String {
    format!("runs_alone:{project}")
}

fn failed_key(project: &str) -> String {
    format!("failed_alone:{project}")
}

fn entry_key(suite: &str, test: &str) -> String {
    format!("{suite}\u{1f}{test}")
}

fn object(text: Option<String>) -> Map<String, Value> {
    text.and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn read(store: &Store, key: &str) -> Map<String, Value> {
    object(store.meta(key).ok().flatten())
}

fn edit(store: &Store, key: &str, f: impl FnOnce(&mut Map<String, Value>) + Send + 'static) {
    let done = store.edit_meta(key, move |old| {
        let mut map = object(old.clone());
        f(&mut map);
        let new = Value::Object(map).to_string();
        (old.as_deref() != Some(new.as_str())).then_some(new)
    });
    if let Err(e) = done {
        tracing::warn!(%key, "not written: {e}");
    }
}

/// Every test on the project's list, by suite and name.
pub fn all(store: &Store, project: &str) -> Vec<Listed> {
    read(store, &list_key(project))
        .iter()
        .filter_map(|(k, v)| {
            let (suite, test) = k.split_once('\u{1f}')?;
            Some(Listed {
                suite: suite.into(),
                test: test.into(),
                since_ms: v["since_ms"].as_u64().unwrap_or(0),
                passes: v["passes"].as_u64().unwrap_or(0) as u32,
            })
        })
        .collect()
}

/// The listed tests of one suite.
pub fn listed(store: &Store, project: &str, suite: &str) -> Vec<String> {
    all(store, project)
        .into_iter()
        .filter(|l| l.suite == suite)
        .map(|l| l.test)
        .collect()
}

/// Put `test` on the list, or start its count again when it is there (it flaked).
pub fn add(store: &Store, project: &str, suite: &str, test: &str, now: u64) {
    let key = entry_key(suite, test);
    edit(store, &list_key(project), move |map| {
        let since = map
            .get(&key)
            .and_then(|v| v["since_ms"].as_u64())
            .unwrap_or(now);
        map.insert(key, json!({"since_ms": since, "passes": 0}));
    });
}

/// `names` of `suite` passed in the parallel pass of a green nightly run: count it, and take off
/// the list those that reached [`PROBATION_PASSES`].
pub fn count_passes(store: &Store, project: &str, suite: &str, names: &[String]) {
    let keys: Vec<String> = names.iter().map(|n| entry_key(suite, n)).collect();
    if read(store, &list_key(project)).is_empty() {
        return;
    }
    edit(store, &list_key(project), move |map| {
        for key in keys {
            let Some(v) = map.get_mut(&key) else {
                continue;
            };
            let passes = v["passes"].as_u64().unwrap_or(0) + 1;
            if passes >= u64::from(PROBATION_PASSES) {
                map.remove(&key);
                tracing::info!(test = %key, "off the runs-alone list: {PROBATION_PASSES} parallel passes");
            } else {
                v["passes"] = json!(passes);
            }
        }
    });
}

/// `test` failed although it was run alone.
pub fn note_failed_alone(store: &Store, project: &str, suite: &str, test: &str, now: u64) {
    let key = entry_key(suite, test);
    let since = now.saturating_sub(WINDOW_DAYS * DAY_MS);
    edit(store, &failed_key(project), move |map| {
        map.retain(|_, at| at.as_u64().unwrap_or(0) >= since);
        map.insert(key, json!(now));
    });
}

/// Whether `test` was seen to fail alone within the flaky window.
pub fn failed_alone(store: &Store, project: &str, suite: &str, test: &str, now: u64) -> bool {
    read(store, &failed_key(project))
        .get(&entry_key(suite, test))
        .and_then(Value::as_u64)
        .is_some_and(|at| at >= now.saturating_sub(WINDOW_DAYS * DAY_MS))
}

/// Whether a name can be written into a command as it is.
fn plain(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_:.-".contains(c))
}

/// Whether `suite` is a cargo suite that can run `test` alone after its parallel pass: its
/// command is the script that reads [`SERIAL_ENV`].
pub fn can_run_alone(suite: &Suite, test: &str) -> bool {
    suite.command.contains("test-shard.py") && plain(test)
}

/// `command` told which tests to run one at a time.
fn with_list(command: &str, tests: &[String]) -> String {
    format!("export {SERIAL_ENV}='{}'; {command}", tests.join(" "))
}

/// `suite` with its commands told to run `tests` alone, or `None` when it has no such test or
/// cannot. The list is part of the command, so it reaches a node and a GitHub runner too.
pub fn alone_suite(suite: &Suite, tests: &[String]) -> Option<Suite> {
    let tests: Vec<String> = tests
        .iter()
        .filter(|t| can_run_alone(suite, t))
        .cloned()
        .collect();
    if tests.is_empty() {
        return None;
    }
    let mut s = suite.clone();
    s.command = with_list(&s.command, &tests);
    s.shard_command = s.shard_command.as_deref().map(|c| with_list(c, &tests));
    Some(s)
}

/// The flaky sightings of the project's tests within the window, most first:
/// `(suite, test, sightings)`.
fn sightings(store: &Store, project: &str, now: u64) -> Vec<(String, String, u64)> {
    store
        .flaky_sightings_since(project, now.saturating_sub(WINDOW_DAYS * DAY_MS))
        .unwrap_or_default()
}

/// The listed tests with their sighting counts, for the settings answer.
pub fn to_json(d: &Daemon, project: &str) -> Value {
    let seen = sightings(&d.store, project, crate::daemon::now_ms());
    all(&d.store, project)
        .into_iter()
        .map(|l| {
            let n = seen
                .iter()
                .find(|s| s.0 == l.suite && s.1 == l.test)
                .map_or(0, |s| s.2);
            json!({"suite": l.suite, "test": l.test, "sightings": n, "passes": l.passes})
        })
        .collect()
}

/// What the named tests share by name: their suite and module.
fn shared(top: &[(String, String, u64)]) -> String {
    let mut parts = vec![];
    for (what, of) in [
        (
            "suite",
            top.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(),
        ),
        (
            "module",
            top.iter()
                .map(|t| t.1.rsplit_once("::").map_or("", |x| x.0))
                .collect(),
        ),
    ] {
        let mut counts = std::collections::BTreeMap::<&str, usize>::new();
        for name in of.into_iter().filter(|n| !n.is_empty()) {
            *counts.entry(name).or_default() += 1;
        }
        parts.extend(
            counts
                .into_iter()
                .filter(|(_, n)| *n > 1)
                .map(|(name, n)| format!("{n} of them are in {what} `{name}`")),
        );
    }
    if parts.is_empty() {
        "Their names show nothing in common.".into()
    } else {
        format!("By name, {}.", parts.join("; "))
    }
}

/// Once a week, one task naming the tests with the most sightings, while none is open.
pub fn weekly_review(d: &Arc<Daemon>, project: ProjectId, name: &str, now: u64) -> Option<TaskId> {
    let key = format!("flaky_weekly:{name}");
    let last: u64 = d
        .store
        .meta(&key)
        .ok()
        .flatten()
        .and_then(|t| t.parse().ok())
        .unwrap_or(0);
    if last != 0 && now < last + WINDOW_DAYS * DAY_MS {
        return None;
    }
    let mut top = sightings(&d.store, name, now);
    top.truncate(WEEKLY_TOP);
    // One test that flaked once is no shared cause.
    if top.len() < 2 || top[0].2 < 2 {
        return None;
    }
    let open = d
        .world()
        .ok()?
        .tasks
        .values()
        .any(|t| t.project == project && !t.state.is_terminal() && t.title == WEEKLY_TITLE);
    if open {
        return None;
    }
    let list: String = top
        .iter()
        .map(|(s, t, n)| format!("- `{t}` of suite `{s}`: {n} sightings\n"))
        .collect();
    let body = format!(
        "These tests were seen flaky most often in the last {WINDOW_DAYS} days:\n\n{list}\n{} Read \
         them and find what they share (the same fixture, port, world or helper), and fix that \
         shared cause. A retry or a longer timeout alone is not a fix.\n\nFiled by the nightly \
         review, once a week.",
        shared(&top)
    );
    let applied = d
        .emit(EventKind::TaskFiled {
            project,
            title: WEEKLY_TITLE.into(),
            body,
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .ok()?;
    let _ = d.store.edit_meta(&key, move |_| Some(now.to_string()));
    applied.effects.iter().find_map(|e| match e {
        Effect::TaskCreated { task } => Some(*task),
        _ => None,
    })
}
