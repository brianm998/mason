// SPDX-License-Identifier: GPL-3.0-or-later

//! The forced whole-suite batch (#2388): the batch tier's `whole_every` rule makes a batch run
//! its suites whole every N landings or after a maximum age, whichever comes first, and a project
//! whose queue is idle for that long gets a whole run on the base tip. Either one is recorded as
//! a `full_tests` row with trigger `batch`, and a green whole run lifts the known-red entries
//! whose tests passed and clears the suite's red record, but only after the tree has landed.

use crate::daemon::{now_ms, Daemon};
use mason_core::full_test as full;
use mason_core::ProjectId;
use mason_landing::config::{whole_due, LandingConfig, WholeEvery};
use mason_store::{FullTestRow, Store};
use std::collections::BTreeMap;
use std::sync::Arc;

/// What the record says about whole runs of a project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Record {
    /// When the last whole run (a forced batch or a full test that ended green or red) started.
    pub last_whole_ms: Option<u64>,
    /// Batches that landed since then.
    pub landings_since: u32,
    /// When the latest batch of any kind formed.
    pub last_batch_ms: Option<u64>,
}

/// The schedule the forced runs are recorded under: the project's first full-test schedule with
/// a trigger, so `decide_full` and the status see them as they do the nightly's.
pub fn schedule_of(p: &crate::config::ProjectCfg) -> Option<String> {
    let specs = p.schedules();
    specs
        .iter()
        .find(|s| {
            s.ci.as_ref()
                .is_some_and(|c| c.at.is_some() || c.when_quiet.is_some())
        })
        .or_else(|| specs.iter().find(|s| s.ci.is_some()))
        .map(|s| s.name.clone())
}

/// Read the record of `p`.
pub fn record(d: &Daemon, p: &crate::config::ProjectCfg) -> Record {
    let mut last: Option<u64> = None;
    for s in p.schedules().iter().filter(|s| s.ci.is_some()) {
        for r in d.store.full_tests(&p.id, &s.name).unwrap_or_default() {
            if r.finished_ms > 0 && (r.verdict == full::GREEN || r.verdict == full::RED) {
                last = last.max(Some(r.started_ms));
            }
        }
    }
    let batches = d.store.batches(Some(&p.id), 500).unwrap_or_default();
    let since = last.unwrap_or(0);
    Record {
        last_whole_ms: last,
        landings_since: batches
            .iter()
            .filter(|b| b.phase == "landed" && b.at > since)
            .count() as u32,
        last_batch_ms: batches.iter().map(|b| b.at).max(),
    }
}

/// Why the batch being verified (counted as the next landing) runs whole, or `None` when it is not due (or there is no rule).
pub fn forced_reason(
    d: &Daemon,
    p: &crate::config::ProjectCfg,
    cfg: &LandingConfig,
    now: u64,
) -> Option<String> {
    let rule = cfg.whole_every()?;
    let r = record(d, p);
    // The batch being verified is the next landing: with `landings = 2` the second batch since a
    // whole run is the whole one.
    whole_due(r.landings_since + 1, r.last_whole_ms, now, &rule)
}

/// The tests of a green whole run that landed, held until the batch is promoted. Nothing lifts
/// from a tree that did not land: [`Pending::lift_after_promotion`] is the only way to write.
#[derive(Debug, Default)]
pub struct Pending {
    passed: Option<BTreeMap<String, Vec<String>>>,
}

impl Pending {
    /// The latest whole run over the batch's tree: a green one keeps what passed, a red one
    /// drops what an earlier run held.
    pub fn saw_run(&mut self, green: bool, passed: &BTreeMap<String, Vec<String>>) {
        self.passed = green.then(|| passed.clone());
    }

    /// Whether a green whole run is held.
    pub fn held(&self) -> bool {
        self.passed.is_some()
    }

    /// The batch landed: lift each ledger entry whose test passed and clear the red record of
    /// each green suite. Returns the entries lifted, as `suite: test`.
    pub fn lift_after_promotion(self, store: &Store, project: &str) -> Vec<String> {
        let mut lifted = vec![];
        for (suite, tests) in self.passed.unwrap_or_default() {
            if !tests.is_empty() {
                for t in store.ledger_lift(&suite, &tests).unwrap_or_default() {
                    lifted.push(format!("{suite}: {t}"));
                }
            }
            let _ = store.clear_suite_red(project, &suite);
        }
        lifted
    }
}

/// Record a forced whole batch that landed at `commit` as a finished green full test with
/// trigger `batch`, and lift what its run proved. Returns the entries lifted.
pub fn record_landed(
    d: &Daemon,
    p: &crate::config::ProjectCfg,
    commit: &str,
    pending: Pending,
    why: &str,
) -> Vec<String> {
    let lifted = pending.lift_after_promotion(&d.store, &p.id);
    add_row(d, p, commit, why, full::GREEN);
    lifted
}

fn add_row(d: &Daemon, p: &crate::config::ProjectCfg, commit: &str, note: &str, verdict: &str) {
    let Some(schedule) = schedule_of(p) else {
        return;
    };
    let now = now_ms();
    if let Ok(id) = d.store.add_full_test(&FullTestRow {
        project: p.id.clone(),
        schedule,
        commit: commit.to_string(),
        trigger: full::BATCH.into(),
        started_ms: now,
        note: note.to_string(),
        ..Default::default()
    }) {
        let _ = d.store.finish_full_test(id, now, verdict, "");
    }
}

/// The idle rule: no batch for `max_age` and the last whole run older than that. Pure.
pub fn idle_due(rec: &Record, now: u64, rule: &WholeEvery) -> bool {
    let max = rule.max_age.as_millis() as u64;
    let old = |t: Option<u64>| t.is_some_and(|t| now.saturating_sub(t) >= max);
    // A project that has never had a whole run has no age to count from.
    old(rec.last_whole_ms) && (rec.last_batch_ms.is_none() || old(rec.last_batch_ms))
}

/// One look, from the schedule tick: start a forced whole run for every project that is idle
/// past its rule. Does not wait for it.
pub fn tick(d: &Arc<Daemon>) {
    let now = now_ms();
    for p in d.projects().values() {
        let Some(pid) = d.project_id_by_name(&p.id) else {
            continue;
        };
        let Ok(cfg) = crate::landing::load_config(d, pid) else {
            continue;
        };
        let Some(rule) = cfg.whole_every() else {
            continue;
        };
        if !idle_due(&record(d, p), now, &rule) {
            continue;
        }
        let key = format!("{}:forced-whole", p.id);
        if !crate::introspect::claim(d, &key) {
            continue;
        }
        let (d2, id) = (d.clone(), p.id.clone());
        let spawned = std::thread::Builder::new()
            .name(format!("whole-{id}"))
            .spawn(move || {
                let said = run_idle(&d2, pid);
                tracing::info!(project = %id, "forced whole run: {said}");
                d2.intro
                    .running
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
            });
        if spawned.is_err() {
            tracing::warn!("could not start a forced whole run");
        }
    }
}

/// Run the batch and clients tiers' suites whole on the base tip, forced, holding slots at a
/// landing's rank. `run_whole` records the result and lifts as a scheduled full test does.
pub fn run_idle(d: &Arc<Daemon>, pid: ProjectId) -> String {
    let go = || -> Result<String, String> {
        let p = d.project(pid).ok_or("no such project")?.clone();
        let cfg = crate::landing::load_config(d, pid)?;
        let mut names: Vec<String> = cfg.batch_suites().unwrap_or_default().to_vec();
        names.extend(cfg.clients_suites().unwrap_or_default().iter().cloned());
        d.fetch_remote(pid)?;
        let tip = mason_landing::git::run(&p.path, &["rev-parse", &p.base_ref()])
            .map(|s| s.trim().to_string())
            .map_err(|e| e.to_string())?;
        let schedule =
            schedule_of(&p).ok_or("the project has no full-test schedule to record in")?;
        let now = now_ms();
        let id = d
            .store
            .add_full_test(&FullTestRow {
                project: p.id.clone(),
                schedule: schedule.clone(),
                commit: tip.clone(),
                trigger: full::BATCH.into(),
                started_ms: now,
                note: "forced whole run: the queue was idle for the rule's max_age".into(),
                ..Default::default()
            })
            .map_err(|e| e.to_string())?;
        match crate::suites::run_whole_ranked(d, pid, &names, &tip, true, true, &|| {
            !d.is_shutting_down()
        }) {
            Ok(w) => {
                let verdict = if w.red() { full::RED } else { full::GREEN };
                let _ = d.store.finish_full_test(id, now_ms(), verdict, "");
                Ok(format!("ran on {}: {verdict}", &tip[..tip.len().min(10)]))
            }
            Err(e) => {
                let _ = d.store.finish_full_test(id, now_ms(), full::CUT_OFF, "");
                Err(e)
            }
        }
    };
    go().unwrap_or_else(|e| format!("could not run: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn passed(suite: &str, tests: &[&str]) -> BTreeMap<String, Vec<String>> {
        BTreeMap::from([(
            suite.to_string(),
            tests.iter().map(|t| t.to_string()).collect(),
        )])
    }

    #[test]
    fn a_green_whole_run_lifts_a_ledger_entry_only_after_promotion() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("s.db")).unwrap();
        store
            .ledger_seen_red("cargo", "t::a", "base", "abc", 1)
            .unwrap();
        let mut pending = Pending::default();
        pending.saw_run(true, &passed("cargo", &["t::a", "t::b"]));
        assert!(pending.held());
        // The run is green but nothing has landed: the entry stays.
        assert!(store.ledger().unwrap().iter().any(|r| r.test == "t::a"));
        let lifted = pending.lift_after_promotion(&store, "scratch");
        assert_eq!(lifted, vec!["cargo: t::a".to_string()]);
        assert!(!store.ledger().unwrap().iter().any(|r| r.test == "t::a"));
    }

    #[test]
    fn a_later_red_run_drops_what_an_earlier_green_one_held() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("s.db")).unwrap();
        store
            .ledger_seen_red("cargo", "t::a", "base", "abc", 1)
            .unwrap();
        let mut pending = Pending::default();
        pending.saw_run(true, &passed("cargo", &["t::a"]));
        pending.saw_run(false, &BTreeMap::new());
        assert!(!pending.held());
        assert!(pending.lift_after_promotion(&store, "scratch").is_empty());
        assert!(store.ledger().unwrap().iter().any(|r| r.test == "t::a"));
    }

    #[test]
    fn idle_means_no_batch_and_no_whole_run_for_the_max_age() {
        let rule = WholeEvery {
            landings: 10,
            max_age: Duration::from_secs(3600),
        };
        let h = 3_600_000u64;
        let rec = |w, b| Record {
            last_whole_ms: w,
            landings_since: 0,
            last_batch_ms: b,
        };
        assert!(idle_due(&rec(Some(0), Some(0)), 2 * h, &rule));
        assert!(idle_due(&rec(Some(0), None), 2 * h, &rule));
        assert!(!idle_due(&rec(Some(0), Some(h + 1)), 2 * h, &rule));
        assert!(!idle_due(&rec(Some(h + 1), Some(0)), 2 * h, &rule));
        assert!(!idle_due(&rec(None, None), 2 * h, &rule));
    }
}
