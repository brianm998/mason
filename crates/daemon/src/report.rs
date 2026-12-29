// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason report` / `GET /report` (s404): throughput, send-backs, waits and interventions, read
//! once from the event log and the store tables. Everything is a count or a sum of recorded
//! rows and events; nothing is estimated. The event half (`Collector`) is fed one event at a
//! time so a test can drive it without a daemon; `build` joins it with the store rows.

use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::contract::DIAGNOSIS_CAUSES;
use mason_core::introspect::{median, p90};
use mason_core::{EventKind, FailClass, Next, State, TaskId};
use mason_engine::{reduce_in_place, World};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const DAY_MS: u64 = 86_400_000;

/// How many tests the slowest-tests list holds.
const SLOWEST_TESTS: usize = 20;

/// What the store tables add to the event log, for the window.
#[derive(Default)]
pub struct Rows {
    /// (kind, project) of each owner intervention in the window.
    pub interventions: Vec<(String, String)>,
    /// (task, at) of each lost step host in the window.
    pub host_losses: Vec<(u64, u64)>,
    /// (suite::test) of each flaky sighting in the window.
    pub flaky: Vec<String>,
    /// The test steps' suite rounds in the window (s1462).
    pub rounds: Vec<mason_store::RoundPhase>,
    /// (project, scope) of each open debt.
    pub open_debts: Vec<(String, String)>,
    /// The slowest tests by median time, longest first (s634).
    pub slowest: Vec<mason_store::SlowTest>,
    /// (phase, note) of each landing batch that began in the window (s702).
    pub batches: Vec<(String, String)>,
    /// The context rows written in the window (s1108).
    pub context: Vec<mason_store::ContextRun>,
    /// The diagnoses made in the window (task 1395).
    pub diagnoses: Vec<CauseRow>,
    /// The post-landing re-runs of known-red tests in the window (task 1380).
    pub ledger_runs: Vec<mason_store::LedgerRun>,
    /// (project, tasks in it) of each landing batch that began in the window (F2).
    pub batch_sizes: Vec<(String, u64)>,
    /// (project, at) of each debt made in the window (F2).
    pub debts_made: Vec<(String, u64)>,
    /// (project, paid at) of each debt paid in the window (F2).
    pub debts_paid: Vec<(String, u64)>,
    /// The landing batches open at some time in the window, with what each stored (s3759).
    pub landing: Vec<crate::report_landing::BatchObs>,
    /// The post-land runs recorded in the window (#3878).
    pub postland_runs: Vec<mason_store::PostlandRun>,
    /// The usage rows of the window, for the prompt-cache section.
    pub cache_usage: Vec<mason_store::UsageRun>,
    /// The first turns and resumes recorded in the folders of the window's tasks.
    pub cache_turns: Vec<crate::report_cache::Turn>,
}

/// One diagnosis as the per-cause counts read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CauseRow {
    /// The listed cause it names; `None` is unlabelled.
    pub cause: Option<String>,
    pub task: u64,
    pub project: String,
    pub at_ms: u64,
}

impl CauseRow {
    /// `None` for a session that ended without a verdict: it diagnosed nothing.
    pub fn of(r: &mason_store::DiagnosisRow, project: String) -> Option<CauseRow> {
        (r.verdict != "none").then(|| CauseRow {
            cause: cause_of(&r.args),
            task: r.task,
            project,
            at_ms: r.at_ms,
        })
    }
}

/// The cause a stored diagnosis names, if it is one of the list. A row written before the list
/// (no cause, or `code`, `outside`, `base`, `pipeline`) has none.
pub fn cause_of(args: &str) -> Option<String> {
    let a: Value = serde_json::from_str(args).ok()?;
    a["cause"]
        .as_str()
        .filter(|c| DIAGNOSIS_CAUSES.contains(c))
        .map(String::from)
}

/// Diagnoses by cause: a count and one example task (the newest row's) for every listed cause,
/// and for the unlabelled rows.
pub fn causes_json(rows: &[CauseRow], project: Option<&str>) -> Value {
    let rows: Vec<&CauseRow> = rows
        .iter()
        .filter(|r| project.is_none_or(|p| p == r.project))
        .collect();
    let tally = |cause: Option<&str>| {
        let of: Vec<_> = rows
            .iter()
            .filter(|r| r.cause.as_deref() == cause)
            .collect();
        let example = of.iter().max_by_key(|r| r.at_ms).map(|r| r.task);
        json!({"count": of.len(), "example_task": example})
    };
    let by_cause: serde_json::Map<String, Value> = DIAGNOSIS_CAUSES
        .iter()
        .map(|c| (c.to_string(), tally(Some(c))))
        .collect();
    json!({"total": rows.len(), "by_cause": by_cause, "unlabelled": tally(None)})
}

#[derive(Default)]
pub struct Collector {
    w: World,
    from: u64,
    to: u64,
    /// task -> admitted at (first claim).
    claims: BTreeMap<u64, u64>,
    /// (day, project) -> landed
    landed: BTreeMap<(String, String), u64>,
    failed: BTreeMap<(String, String), u64>,
    lead_ms: BTreeMap<String, Vec<u64>>,
    /// (project, normalized reason) -> count
    send_backs: BTreeMap<(String, String), u64>,
    /// suite name -> send-backs naming it
    suites: BTreeMap<String, u64>,
    /// (reason, class) -> count
    failures: BTreeMap<(String, &'static str), u64>,
    /// class -> each wait's length in the window
    waits: BTreeMap<String, Vec<u64>>,
    /// task -> project name, as last seen
    projects: BTreeMap<u64, String>,
    /// The step runs whose work a send-back rejected.
    sent_back_runs: BTreeSet<u64>,
    /// (project, class, stage) -> each step run's time inside the window, in ms (F2).
    runs_ms: BTreeMap<(String, String, String), Vec<u64>>,
    /// The tasks an event inside the window touched.
    active: BTreeSet<u64>,
    /// Each land step run inside the window (s3759).
    lands: Vec<crate::report_landing::LandStep>,
}

impl Collector {
    pub fn new(from: u64, to: u64) -> Self {
        Collector {
            w: World::new(),
            from,
            to,
            ..Default::default()
        }
    }

    fn project_of(&self, t: &TaskId) -> String {
        self.w
            .tasks
            .get(t)
            .and_then(|x| self.w.projects.get(&x.project))
            .map(|p| p.name.clone())
            .unwrap_or_default()
    }

    pub fn feed(&mut self, event: &mason_core::Event) {
        let at = event.at.0;
        let inw = at >= self.from && at < self.to;
        // The work sent back is the latest run, by now, of the step it goes back to.
        if let EventKind::SentBack { task, to_step, .. } = &event.kind {
            let run = self
                .w
                .step_runs
                .values()
                .filter(|r| r.task == *task && r.name == *to_step)
                .map(|r| r.id.0)
                .max();
            self.sent_back_runs.extend(run);
        }
        match &event.kind {
            EventKind::Admitted {
                task,
                entry: Some(_),
            } => {
                self.claims.entry(task.0).or_insert(at);
            }
            EventKind::StepSucceeded {
                task,
                next:
                    Some(Next {
                        state: State::Landed,
                        ..
                    }),
            }
            | EventKind::ClosedNoChange { task, .. } => {
                let p = self.project_of(task);
                if inw {
                    *self.landed.entry((day_of(at), p.clone())).or_default() += 1;
                    if let Some(c) = self.claims.get(&task.0) {
                        self.lead_ms
                            .entry(p)
                            .or_default()
                            .push(at.saturating_sub(*c));
                    }
                }
            }
            EventKind::SentBack { task, reason, .. } if inw => {
                let p = self.project_of(task);
                for s in suites_in(reason) {
                    *self.suites.entry(s).or_default() += 1;
                }
                *self.send_backs.entry((p, normalize(reason))).or_default() += 1;
            }
            EventKind::StepFailed {
                task,
                reason,
                class,
                ..
            } if inw => {
                let p = self.project_of(task);
                *self.failed.entry((day_of(at), p)).or_default() += 1;
                let c = match class {
                    Some(FailClass::Code) => "code",
                    Some(FailClass::Outside) => "outside",
                    None => "unclassified",
                };
                *self.failures.entry((normalize(reason), c)).or_default() += 1;
            }
            _ => {}
        }
        // Only what the comparison needs, taken before the event is applied.
        let open: Vec<(TaskId, mason_core::StepRunId, Option<mason_core::StepRun>)> = self
            .w
            .open_runs()
            .iter()
            .map(|(t, r)| (*t, *r, self.w.step_runs.get(r).cloned()))
            .collect();
        let waits: Vec<mason_core::Wait> = self.w.waits.values().cloned().collect();
        let Ok((_, touched)) = reduce_in_place(&mut self.w, event) else {
            return;
        };
        for (t, r, run) in open {
            if self.w.open_run(t) != Some(r) {
                if let Some(run) = run {
                    self.note_run(&t, &run, at);
                }
            }
        }
        for wait in &waits {
            if self
                .w
                .waits
                .get(&wait.task)
                .is_none_or(|n| n.since != wait.since)
            {
                self.note_wait(wait, at);
            }
        }
        if inw {
            self.active.extend(touched.tasks.iter().map(|t| t.0));
        }
        // A project's name changes every task under it; those events are rare.
        if touched.projects.is_empty() {
            for id in &touched.tasks {
                self.record_project(*id);
            }
        } else {
            let ids: Vec<TaskId> = self.w.tasks.keys().copied().collect();
            for id in ids {
                self.record_project(id);
            }
        }
    }

    fn record_project(&mut self, id: TaskId) {
        let name = self
            .w
            .tasks
            .get(&id)
            .and_then(|t| self.w.projects.get(&t.project))
            .map(|p| p.name.clone());
        if let Some(name) = name {
            self.projects.insert(id.0, name);
        }
    }

    /// A step run's time inside the window, for the runner hours (F2).
    fn note_run(&mut self, task: &TaskId, run: &mason_core::StepRun, end: u64) {
        let (lo, hi) = (run.started_at.0.max(self.from), end.min(self.to));
        if hi > lo {
            if run.step == State::Landing {
                self.lands.push(crate::report_landing::LandStep {
                    project: self.project_of(task),
                    task: task.0,
                    from: lo,
                    to: hi,
                });
            }
            let key = (
                self.project_of(task),
                format!("{:?}", run.step).to_lowercase(),
                run.name.clone(),
            );
            self.runs_ms.entry(key).or_default().push(hi - lo);
        }
    }

    fn note_wait(&mut self, wait: &mason_core::Wait, end: u64) {
        let (lo, hi) = (wait.since.0.max(self.from), end.min(self.to));
        if hi > lo {
            self.waits
                .entry(wait.class_name())
                .or_default()
                .push(hi - lo);
        }
    }

    /// Join with the store rows. Waits still going count up to the end of the window.
    pub fn finish(mut self, rows: &Rows, project: Option<&str>) -> Value {
        let open: Vec<_> = self.w.waits.values().cloned().collect();
        let to = self.to;
        for wait in &open {
            self.note_wait(wait, to);
        }
        let open_runs: Vec<_> = self
            .w
            .open_runs()
            .iter()
            .filter_map(|(t, r)| self.w.step_runs.get(r).map(|run| (*t, run.clone())))
            .collect();
        for (t, run) in &open_runs {
            self.note_run(t, run, to);
        }
        let in_p = |p: &str| project.is_none_or(|x| x == p);
        let per_day = |m: &BTreeMap<(String, String), u64>| -> Value {
            let mut days: BTreeMap<&str, BTreeMap<&str, u64>> = BTreeMap::new();
            for ((d, p), n) in m.iter().filter(|((_, p), _)| in_p(p)) {
                days.entry(d).or_default().insert(p, *n);
            }
            json!(days)
        };
        let total = |m: &BTreeMap<(String, String), u64>| -> u64 {
            m.iter().filter(|((_, p), _)| in_p(p)).map(|(_, n)| n).sum()
        };
        let leads: Vec<u64> = self
            .lead_ms
            .iter()
            .filter(|(p, _)| in_p(p))
            .flat_map(|(_, v)| v.iter().copied())
            .collect();
        let mut sb: BTreeMap<&str, u64> = BTreeMap::new();
        for ((_, r), n) in self.send_backs.iter().filter(|((p, _), _)| in_p(p)) {
            *sb.entry(r).or_default() += n;
        }
        let sb_total: u64 = sb.values().sum();
        let mut fails: Vec<Value> = self
            .failures
            .iter()
            .map(|((r, c), n)| json!({"reason": r, "class": c, "count": n}))
            .collect();
        fails.sort_by_key(|v| std::cmp::Reverse(v["count"].as_u64()));
        let mut waits: Vec<Value> = self
            .waits
            .iter()
            .map(|(c, v)| {
                json!({"class": c, "count": v.len(), "total_ms": v.iter().sum::<u64>(),
                       "median_ms": median(v.clone())})
            })
            .collect();
        waits.sort_by_key(|v| std::cmp::Reverse(v["total_ms"].as_u64()));
        let mut iv: BTreeMap<&str, u64> = BTreeMap::new();
        for (k, _) in rows.interventions.iter().filter(|(_, p)| in_p(p)) {
            *iv.entry(k).or_default() += 1;
        }
        let losses = rows
            .host_losses
            .iter()
            .filter(|(t, _)| self.projects.get(t).is_some_and(|p| in_p(p)) || (project.is_none()))
            .count();
        let mut flaky: BTreeMap<&str, u64> = BTreeMap::new();
        for f in &rows.flaky {
            *flaky.entry(f).or_default() += 1;
        }
        let debts: Vec<Value> = rows
            .open_debts
            .iter()
            .filter(|(p, _)| in_p(p))
            .map(|(p, s)| json!({"project": p, "scope": s}))
            .collect();
        let slowest: Vec<Value> = rows
            .slowest
            .iter()
            .filter(|t| in_p(&t.project))
            .take(SLOWEST_TESTS)
            .map(|t| {
                let share = if t.suite_total_ms == 0 {
                    0.0
                } else {
                    (t.median_ms as f64 * 1000.0 / t.suite_total_ms as f64).round() / 10.0
                };
                json!({"project": t.project, "suite": t.suite, "test": t.test, "host": t.host,
                       "median_ms": t.median_ms, "runs": t.runs, "share_percent": share})
            })
            .collect();
        let (runner_hours, stage_times) = runner_times(&self.runs_ms, project);
        let debt_in = |v: &[(String, u64)]| v.iter().filter(|(p, _)| in_p(p)).count();
        let sizes: Vec<u64> = rows
            .batch_sizes
            .iter()
            .filter(|(p, _)| in_p(p))
            .map(|(_, n)| *n)
            .collect();
        let open_n = rows.open_debts.iter().filter(|(p, _)| in_p(p)).count();
        let landing = crate::report_landing::section(
            &self.lands,
            &rows.landing,
            &rows.postland_runs,
            project,
            to,
        );
        let prompt_cache =
            crate::report_cache::section(&rows.cache_usage, &rows.cache_turns, project);
        json!({
            "prompt_cache": prompt_cache,
            "landing": landing,
            "runner_hours": runner_hours,
            "stage_times": stage_times,
            "batch_size": {"batches": sizes.len(), "tasks": sizes.iter().sum::<u64>(),
                           "median": median(sizes.clone()), "max": sizes.iter().max()},
            "debts": {"made": debt_in(&rows.debts_made), "paid": debt_in(&rows.debts_paid),
                      "open": open_n, "repay_tasks_open": open_n},
            "slowest_tests": slowest,
            "from": self.from, "to": self.to, "project": project,
            "landed": {"total": total(&self.landed), "per_day": per_day(&self.landed)},
            "failed": {"total": total(&self.failed), "per_day": per_day(&self.failed)},
            "lead_time_ms": {"median": median(leads.clone()), "p90": p90(leads.clone()),
                             "samples": leads.len()},
            "send_backs": {"total": sb_total, "by_reason": sb, "by_suite": self.suites},
            "failures": fails,
            "waits": waits,
            "interventions": {"total": iv.values().sum::<u64>(), "by_kind": iv},
            "host_losses": losses,
            "flaky": {"sightings": rows.flaky.len(), "by_test": flaky},
            "fail_first": fail_first(rows.rounds.iter().filter(|r| in_p(&r.project))),
            "open_debts": debts,
            "diagnoses": causes_json(&rows.diagnoses, project),
            "batches": batch_counts(&rows.batches),
            "ledger_runs": ledger_times(&rows.ledger_runs, project),
            "context": crate::context::by_fill(
                rows.context.iter().filter(|r| in_p(&r.project)),
                &self.sent_back_runs,
            ),
        })
    }
}

/// Runner time by class and by stage, and the time each stage's runs took (F2). `runner_hours`
/// sums the step runs' wall time; `stage_times` is the lead time per stage.
fn runner_times(
    runs: &BTreeMap<(String, String, String), Vec<u64>>,
    project: Option<&str>,
) -> (Value, Value) {
    let mut by_stage: BTreeMap<(&str, &str), Vec<u64>> = BTreeMap::new();
    for ((p, c, s), v) in runs
        .iter()
        .filter(|((p, _, _), _)| project.is_none_or(|x| x == p))
    {
        let _ = p;
        by_stage.entry((c, s)).or_default().extend(v);
    }
    let hours = |ms: u64| (ms as f64 / 36_000.0).round() / 100.0;
    let mut by_class: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    let mut stages: Vec<Value> = vec![];
    for ((c, s), v) in &by_stage {
        let total: u64 = v.iter().sum();
        let e = by_class.entry(c).or_default();
        e.0 += v.len() as u64;
        e.1 += total;
        stages.push(
            json!({"class": c, "stage": s, "runs": v.len(), "total_ms": total,
                           "hours": hours(total), "median_ms": median(v.clone()),
                           "p90_ms": p90(v.clone())}),
        );
    }
    stages.sort_by_key(|v| std::cmp::Reverse(v["total_ms"].as_u64()));
    let classes: Vec<Value> = by_class
        .iter()
        .map(|(c, (n, t))| json!({"class": c, "runs": n, "total_ms": t, "hours": hours(*t)}))
        .collect();
    let total: u64 = by_class.values().map(|(_, t)| t).sum();
    (
        json!({"total_ms": total, "hours": hours(total), "by_class": classes, "by_stage": stages}),
        json!(stages),
    )
}

/// `YYYY-MM-DD` (UTC) of a millisecond time.
pub fn day_of(ms: u64) -> String {
    let z = (ms / DAY_MS) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The names in backticks in a reason: the suites that sent a task back.
fn suites_in(reason: &str) -> Vec<String> {
    reason
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|s| !s.is_empty() && !s.contains(' '))
        .map(String::from)
        .collect()
}

/// A reason with what varies taken out (names in backticks, numbers, ids), so equal causes
/// count together.
pub fn normalize(reason: &str) -> String {
    let mut out = String::new();
    let mut tick = false;
    let mut num = false;
    for ch in reason.chars().take_while(|c| *c != '\n') {
        if ch == '`' {
            if tick {
                out.push_str("_`");
            } else {
                out.push('`');
            }
            tick = !tick;
            continue;
        }
        if tick {
            continue;
        }
        if ch.is_ascii_digit() {
            if !num {
                out.push('N');
            }
            num = true;
            continue;
        }
        num = false;
        out.push(ch.to_ascii_lowercase());
    }
    let t = out.trim();
    t.chars().take(100).collect()
}

/// Batches by what became of them (s702). A batch whose suite was killed at its limit is a
/// timeout, counted apart from the reds: its note says `timed out once` or `timed out twice`.
fn batch_counts(batches: &[(String, String)]) -> Value {
    let timed = |n: &str| {
        n.contains(crate::landing::TIMED_OUT_ONCE) || n.contains(crate::landing::TIMED_OUT_TWICE)
    };
    let held = |n: &str| n.contains(crate::landing::TIMED_OUT_TWICE);
    json!({
        "total": batches.len(),
        "landed": batches.iter().filter(|(p, _)| p == "landed").count(),
        "red": batches.iter().filter(|(p, n)| p != "landed" && matches!(p.as_str(), "red" | "parked" | "failed") && !timed(n)).count(),
        "timed_out": batches.iter().filter(|(_, n)| timed(n)).count(),
        "timed_out_twice": batches.iter().filter(|(_, n)| held(n)).count(),
        // Landings by mode (#1673): alone under `verify = "after"`, or in a batch.
        "landed_by_mode": {
            "alone": batches.iter().filter(|(p, n)| p == "landed" && n.contains(crate::landing::LANDED_ALONE)).count(),
            "batched": batches.iter().filter(|(p, n)| p == "landed" && !n.contains(crate::landing::LANDED_ALONE)).count(),
        },
        "post_land_reds": batches.iter().filter(|(_, n)| n.contains(crate::landing::POST_LAND_RED)).count(),
    })
}

/// Per suite (s1462): the rounds recorded, the mean time to a round's first red, and the slot
/// time not spent because a fail-first phase ended the round. `saved_unknown` counts the
/// rounds so ended whose rest had no recorded time.
fn fail_first<'a>(rounds: impl Iterator<Item = &'a mason_store::RoundPhase>) -> Value {
    let mut by: BTreeMap<&str, Vec<&mason_store::RoundPhase>> = BTreeMap::new();
    for r in rounds {
        by.entry(&r.suite).or_default().push(r);
    }
    by.into_iter()
        .map(|(suite, v)| {
            let reds: Vec<u64> = v.iter().filter_map(|r| r.first_red_ms).collect();
            let mean = (!reds.is_empty()).then(|| reds.iter().sum::<u64>() / reds.len() as u64);
            json!({
                "suite": suite,
                "rounds": v.len(),
                "red_rounds": reds.len(),
                "red_in_first_phase": v.iter().filter(|r| r.red_first).count(),
                "mean_first_red_ms": mean,
                "saved_ms": v.iter().filter_map(|r| r.saved_ms).sum::<u64>(),
                "saved_unknown": v.iter().filter(|r| r.red_first && r.saved_ms.is_none()).count(),
            })
        })
        .collect()
}

/// The wall time of the `~ledger` re-runs, one entry per project, suite and the floor they ran
/// under (task 1380), the longest total first.
fn ledger_times(runs: &[mason_store::LedgerRun], project: Option<&str>) -> Value {
    let mut by: BTreeMap<(&str, &str, u64), Vec<u64>> = BTreeMap::new();
    for r in runs
        .iter()
        .filter(|r| project.is_none_or(|p| p == r.project))
    {
        by.entry((&r.project, &r.suite, r.floor_s))
            .or_default()
            .push(r.ms);
    }
    let mut out: Vec<Value> = by
        .into_iter()
        .map(|((p, s, floor), ms)| {
            json!({"project": p, "suite": s, "floor_s": floor, "runs": ms.len(),
                   "median_ms": median(ms.clone()), "max_ms": ms.iter().max(),
                   "total_ms": ms.iter().sum::<u64>()})
        })
        .collect();
    out.sort_by_key(|v| std::cmp::Reverse(v["total_ms"].as_u64()));
    json!(out)
}

/// Answers kept for `mason report` and `mason digest` (F2). The raw rows take longer to read than
/// the CLI waits, so a request never reads them: it is answered from the last answer made, and a
/// stale or missing one is made on a thread of its own, not on the request pool.
#[derive(Default)]
pub struct Rollup {
    inner: std::sync::Mutex<RollupInner>,
}

#[derive(Default)]
struct RollupInner {
    /// key -> (made at, answer)
    done: BTreeMap<String, (u64, Value)>,
    running: BTreeSet<String>,
}

/// How long an answer stands before the next request makes a new one.
const ROLLUP_TTL_MS: u64 = 60_000;

impl Rollup {
    /// Make the answer for `key` now, on this thread, and keep it.
    pub fn refresh(&self, key: &str, make: impl FnOnce() -> Value) -> Value {
        // Freed however `make` ends: a panic must not keep the key from being refreshed again.
        struct Running<'a>(&'a Rollup, &'a str);
        impl Drop for Running<'_> {
            fn drop(&mut self) {
                let mut g = self.0.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.running.remove(self.1);
            }
        }
        let _running = Running(self, key);
        let v = make();
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.done.insert(key.to_string(), (now_ms(), v.clone()));
        v
    }

    /// The kept answer for `key`, marked with when it was made. A missing or stale one starts a
    /// refresh on its own thread (once at a time per key); with none kept the reply says it is
    /// `computing` and the caller asks again.
    pub fn answer(
        self: &std::sync::Arc<Self>,
        key: &str,
        make: impl FnOnce() -> Value + Send + 'static,
    ) -> Value {
        let me = self.clone();
        let now = now_ms();
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let kept = g.done.get(key).cloned();
        let stale = kept
            .as_ref()
            .is_none_or(|(at, _)| now.saturating_sub(*at) >= ROLLUP_TTL_MS);
        if stale && g.running.insert(key.to_string()) {
            let key = key.to_string();
            let spawned = std::thread::Builder::new()
                .name("report-rollup".into())
                .spawn({
                    let key = key.clone();
                    move || {
                        me.refresh(&key, make);
                    }
                });
            if spawned.is_err() {
                g.running.remove(&key);
            }
        }
        match kept {
            Some((at, mut v)) => {
                v["as_of"] = json!(at);
                v["source"] = json!("rollup");
                v
            }
            None => json!({"computing": true, "source": "rollup"}),
        }
    }
}

/// `GET /report` and `GET /digest`: [`Rollup::answer`] for a key made of the route and its query.
pub fn cached(
    d: &std::sync::Arc<Daemon>,
    key: String,
    make: impl FnOnce(&Daemon) -> Value + Send + 'static,
) -> Value {
    let d2 = d.clone();
    d.report_rollup.answer(&key, move || make(&d2))
}

/// The report for the last `days` days, read once.
pub fn report(d: &Daemon, project: Option<&str>, days: u64) -> Value {
    let to = now_ms();
    let from = to.saturating_sub(days.max(1) * DAY_MS);
    let mut c = Collector::new(from, to);
    let mut after = 0u64;
    while let Ok(batch) = d.store.read_since(after, 5000) {
        if batch.is_empty() {
            break;
        }
        for se in batch {
            after = se.seq;
            c.feed(&se.event);
        }
    }
    let diagnoses = d
        .store
        .diagnoses(None)
        .unwrap_or_default()
        .iter()
        .filter(|r| r.at_ms >= from && r.at_ms < to)
        .filter_map(|r| CauseRow::of(r, c.project_of(&TaskId(r.task))))
        .collect();
    let batch_rows: Vec<_> = d
        .store
        .batches(project, 2000)
        .unwrap_or_default()
        .into_iter()
        .filter(|b| b.at >= from && b.at < to)
        .collect();
    let all_debts = d.store.debts(None, false).unwrap_or_default();
    let cache_usage: Vec<mason_store::UsageRun> = d
        .store
        .usage_runs_since(from / 1000)
        .unwrap_or_default()
        .into_iter()
        .filter(|u| u.at < to / 1000 + 1)
        .collect();
    let cache_turns = crate::report_cache::read(
        &c.active,
        &cache_usage,
        |task| c.projects.get(&task).cloned(),
        |run| {
            c.w.step_runs
                .get(&mason_core::StepRunId(run))
                .map(|r| r.started_at.0)
        },
        |task| d.cfg.task_dir(task),
        (from, to),
        project,
    );
    let rows = Rows {
        cache_usage,
        cache_turns,
        landing: crate::report_landing::read(&d.store, project, from, to),
        postland_runs: d.store.postland_runs(project, from, to).unwrap_or_default(),
        diagnoses,
        interventions: d
            .store
            .interventions(from)
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.at < to && r.who != "pipeline" && r.kind != "refused_answer")
            .map(|r| (r.kind, r.project))
            .collect(),
        host_losses: d
            .store
            .host_losses_since(from)
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.lost_at_ms < to)
            .map(|r| (r.task, r.lost_at_ms))
            .collect(),
        flaky: d
            .store
            .flaky_since(from)
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, _, at)| *at < to)
            .map(|(s, t, _)| format!("{s}::{t}"))
            .collect(),
        rounds: d
            .store
            .round_phases_since(from)
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.at_ms < to)
            .collect(),
        open_debts: d
            .store
            .debts(None, true)
            .unwrap_or_default()
            .into_iter()
            .map(|x| (x.project, x.scope))
            .collect(),
        slowest: d
            .store
            .slowest_tests(project, SLOWEST_TESTS)
            .unwrap_or_default(),
        context: d.store.context_runs_since(from).unwrap_or_default(),
        ledger_runs: d
            .store
            .ledger_runs_since(from)
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.at_ms < to)
            .collect(),
        batches: batch_rows
            .iter()
            .map(|b| (b.phase.clone(), b.note.clone()))
            .collect(),
        batch_sizes: batch_rows
            .iter()
            .map(|b| {
                (
                    b.project.clone(),
                    b.tasks.split(',').filter(|t| !t.trim().is_empty()).count() as u64,
                )
            })
            .collect(),
        debts_made: all_debts
            .iter()
            .filter(|x| x.at >= from && x.at < to)
            .map(|x| (x.project.clone(), x.at))
            .collect(),
        debts_paid: all_debts
            .iter()
            .filter(|x| x.status == "paid" && x.paid_at >= from && x.paid_at < to)
            .map(|x| (x.project.clone(), x.paid_at))
            .collect(),
    };
    let mut report = c.finish(&rows, project);
    let (split_batches, split_runs) = d
        .store
        .batch_split_counts(project, from, to)
        .unwrap_or_default();
    report["batches"]["split"] = json!(split_batches);
    report["batches"]["split_runs"] = json!(split_runs);
    report["batches"]["fix_forward"] = crate::fixagent::counts(d, project, from, to);
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_core::{Entry, Priority, ProjectId, Route, Timestamp, TrustSource};

    fn ev(at: u64, kind: EventKind) -> mason_core::Event {
        mason_core::Event {
            at: Timestamp(at),
            kind,
        }
    }

    #[test]
    fn a_round_row_with_no_first_phase_time_still_reports() {
        let row = |phase1_ms, red_first, first_red_ms| mason_store::RoundPhase {
            project: "p".into(),
            task: 1,
            suite: "cargo".into(),
            round: 1,
            phase1_ms,
            red_first,
            saved_ms: None,
            first_red_ms,
            at_ms: 1,
        };
        // An old row (a first phase ended the round) and a new one (null `phase1_ms`).
        let rows = [row(Some(5), true, Some(7)), row(None, false, Some(9))];
        let v = fail_first(rows.iter());
        assert_eq!(v[0]["rounds"], 2);
        assert_eq!(v[0]["red_rounds"], 2);
        assert_eq!(v[0]["red_in_first_phase"], 1);
        assert_eq!(v[0]["mean_first_red_ms"], 8);
    }

    fn filed(at: u64, p: u64) -> mason_core::Event {
        ev(
            at,
            EventKind::TaskFiled {
                project: ProjectId(p),
                title: "t".into(),
                body: String::new(),
                priority: Priority::Normal,
                trust: TrustSource::Owner,
                explored: true,
                proposed: false,
                blockers: vec![],
                not_before: None,
            },
        )
    }

    fn admit(at: u64, t: u64) -> mason_core::Event {
        ev(
            at,
            EventKind::Admitted {
                task: TaskId(t),
                entry: Some(Entry {
                    def: "d".into(),
                    step: "develop".into(),
                    state: State::Developing,
                    route: Route::Explore,
                }),
            },
        )
    }

    fn step(at: u64, t: u64, to: State) -> mason_core::Event {
        ev(
            at,
            EventKind::StepSucceeded {
                task: TaskId(t),
                next: Some(Next {
                    step: String::new(),
                    state: to,
                }),
            },
        )
    }

    #[test]
    fn days_are_utc_dates() {
        assert_eq!(day_of(0), "1970-01-01");
        assert_eq!(day_of(1_763_078_400_000), "2025-11-14");
        assert_eq!(day_of(1_763_078_400_000 - 1), "2025-11-13");
    }

    #[test]
    fn reasons_are_normalized() {
        assert_eq!(
            normalize("suite `a-b` is red: 12 tests failed\nmore"),
            "suite `_` is red: N tests failed"
        );
        assert_eq!(suites_in("suite `x` and `y z` and `w`"), vec!["x", "w"]);
    }

    #[test]
    fn diagnoses_are_counted_by_cause_with_the_newest_task_as_the_example() {
        let row = |task, at_ms, project: &str, verdict: &str, args: &str| {
            let r = mason_store::DiagnosisRow {
                id: at_ms,
                task,
                at_ms,
                verdict: verdict.into(),
                args: args.into(),
                status: "pending".into(),
                decided_ms: 0,
                card: String::new(),
                failed_at: 0,
            };
            CauseRow::of(&r, project.into())
        };
        assert_eq!(row(9, 1, "p", "none", r#"{"ran_on":"x"}"#), None);
        let rows: Vec<CauseRow> = [
            row(1, 10, "p", "retry", r#"{"cause":"flaky_test"}"#),
            row(2, 30, "p", "retry", r#"{"cause":"flaky_test"}"#),
            row(3, 20, "p", "retry", r#"{"cause":"flaky_test"}"#),
            row(4, 40, "p", "explore", r#"{"cause":"plan_gap"}"#),
            row(5, 50, "q", "repeat", r#"{"cause":"code_defect"}"#),
            row(6, 60, "p", "retry", r#"{"cause":"outside"}"#),
            row(7, 70, "p", "handoff", r#"{"summary":"before the cause"}"#),
        ]
        .into_iter()
        .flatten()
        .collect();
        let v = causes_json(&rows, None);
        assert_eq!(v["total"], 7, "{v:#}");
        assert_eq!(v["by_cause"].as_object().unwrap().len(), 9);
        assert_eq!(
            v["by_cause"]["flaky_test"],
            json!({"count": 3, "example_task": 2})
        );
        assert_eq!(v["by_cause"]["plan_gap"]["count"], 1);
        assert_eq!(v["by_cause"]["code_defect"]["example_task"], 5);
        assert_eq!(
            v["by_cause"]["base_red"],
            json!({"count": 0, "example_task": null})
        );
        assert_eq!(v["unlabelled"], json!({"count": 2, "example_task": 7}));
        let p = causes_json(&rows, Some("p"));
        assert_eq!(p["total"], 6);
        assert_eq!(p["by_cause"]["code_defect"]["count"], 0);
        // The report carries the same block.
        let report = Collector::new(0, DAY_MS).finish(
            &Rows {
                diagnoses: rows,
                ..Default::default()
            },
            Some("p"),
        );
        assert_eq!(report["diagnoses"], p);
    }

    #[test]
    fn batch_timeouts_are_counted_apart_from_reds() {
        let b = |p: &str, n: &str| (p.to_string(), n.to_string());
        let v = batch_counts(&[
            b(
                "landed",
                "cargo-workspace timed out once and was green on a rerun",
            ),
            b("landed", ""),
            b("failed", "batch #1 timed out twice in cargo-workspace"),
            b("red", "cargo-workspace"),
        ]);
        assert_eq!(v["total"], 4);
        assert_eq!(v["landed"], 2);
        assert_eq!(v["red"], 1);
        assert_eq!(v["timed_out"], 2);
        assert_eq!(v["timed_out_twice"], 1);
    }

    #[test]
    fn send_backs_are_counted_by_peak_context_fill() {
        let mut c = Collector::new(0, DAY_MS);
        let register = ev(
            0,
            EventKind::ProjectRegistered {
                project: ProjectId(1),
                name: "p".into(),
            },
        );
        for e in [register, filed(0, 1), filed(0, 1), admit(1, 0), admit(1, 1)] {
            c.feed(&e);
        }
        let to = |t: u64, name: &str, state: State| {
            ev(
                2,
                EventKind::StepSucceeded {
                    task: TaskId(t),
                    next: Some(Next {
                        step: name.into(),
                        state,
                    }),
                },
            )
        };
        let open = |c: &Collector, t: u64| c.w.open_run(TaskId(t)).unwrap().0;
        // Task 0: develop, sent back by its test, develop again, landed.
        let first = open(&c, 0);
        c.feed(&to(0, "test", State::Testing));
        c.feed(&ev(
            3,
            EventKind::SentBack {
                task: TaskId(0),
                reason: "red".into(),
                to_step: "develop".into(),
            },
        ));
        let second = open(&c, 0);
        c.feed(&to(0, "test", State::Testing));
        c.feed(&to(0, "", State::Landed));
        // Task 1: develop once, never sent back.
        let other = open(&c, 1);
        let row = |run, session: &str, peak_used, compactions| mason_store::ContextRun {
            attempt: format!("r{run}"),
            session: session.into(),
            run,
            project: "p".into(),
            step: "develop".into(),
            peak_used,
            final_used: peak_used,
            window: 100,
            compactions,
            ..Default::default()
        };
        let rows = Rows {
            context: vec![
                // Two sessions of one run count once, at the higher peak.
                row(first, "a", 20, 0),
                row(first, "b", 80, 0),
                row(second, "c", 30, 1),
                row(other, "d", 76, 0),
            ],
            ..Default::default()
        };
        let v = c.finish(&rows, None);
        assert_eq!(
            v["context"],
            json!([
                {"step": "develop", "bucket": "75-90%", "runs": 2, "sent_back": 1, "rate_percent": 50},
                {"step": "develop", "bucket": "compacted", "runs": 1, "sent_back": 0, "rate_percent": 0},
            ])
        );
    }

    #[test]
    fn a_refused_event_leaves_the_report_as_it_was() {
        let wstart = ev(
            3_000,
            EventKind::WaitStarted {
                task: TaskId(0),
                on: "x".into(),
                class: Some("test-suite".into()),
            },
        );
        let wend = ev(13_000, EventKind::WaitEnded { task: TaskId(0) });
        let register = ev(
            0,
            EventKind::ProjectRegistered {
                project: ProjectId(1),
                name: "p".into(),
            },
        );
        let log = vec![
            register,
            filed(0, 1),
            admit(1_000, 0),
            step(2_000, 0, State::Testing),
            wstart,
            wend,
            step(20_000, 0, State::Landed),
        ];
        // A step success for a task that does not exist: the reducer refuses it.
        // (not to Landed: the landing count reads the event before the reducer sees it).
        let refused = step(5_000, 77, State::Testing);
        let run = |evs: &[mason_core::Event]| {
            let mut c = Collector::new(0, DAY_MS);
            for e in evs {
                c.feed(e);
            }
            c.finish(&Rows::default(), None)
        };
        let mut with = log.clone();
        with.insert(5, refused);
        assert_eq!(run(&log), run(&with));
        let v = run(&log);
        assert_eq!(v["waits"][0]["total_ms"], 10_000, "{v:#}");
    }

    #[test]
    fn a_task_filed_after_its_project_is_counted_under_that_project() {
        let mut c = Collector::new(0, DAY_MS);
        for e in [
            ev(
                0,
                EventKind::ProjectRegistered {
                    project: ProjectId(1),
                    name: "p".into(),
                },
            ),
            filed(10, 1),
            admit(20, 0),
            step(30, 0, State::Landed),
        ] {
            c.feed(&e);
        }
        assert_eq!(c.projects.get(&0).map(String::as_str), Some("p"));
        let v = c.finish(&Rows::default(), Some("p"));
        assert_eq!(v["landed"]["total"], 1, "{v:#}");
    }

    #[test]
    fn every_section_counts_a_small_synthetic_log() {
        let day1 = DAY_MS;
        let mut c = Collector::new(0, 3 * DAY_MS);
        let wstart = |at, t, class: &str| {
            ev(
                at,
                EventKind::WaitStarted {
                    task: TaskId(t),
                    on: "x".into(),
                    class: Some(class.into()),
                },
            )
        };
        let wend = |at, t| ev(at, EventKind::WaitEnded { task: TaskId(t) });
        let sent = |at, t, r: &str| {
            ev(
                at,
                EventKind::SentBack {
                    task: TaskId(t),
                    reason: r.into(),
                    to_step: "develop".into(),
                },
            )
        };
        let events = vec![
            ev(
                0,
                EventKind::ProjectRegistered {
                    project: ProjectId(1),
                    name: "p".into(),
                },
            ),
            ev(
                0,
                EventKind::ProjectRegistered {
                    project: ProjectId(2),
                    name: "q".into(),
                },
            ),
            filed(0, 1), // task 0 in p
            filed(0, 1), // task 1 in p
            filed(0, 2), // task 2 in q
            admit(1_000, 0),
            admit(1_000, 1),
            admit(1_000, 2),
            step(2_000, 0, State::Testing),
            step(2_500, 2, State::Testing),
            wstart(3_000, 0, "test-suite"),
            wend(13_000, 0),
            sent(14_000, 0, "suite `cargo-workspace` is red: 3 tests failed"),
            step(15_000, 0, State::Testing),
            wstart(16_000, 0, "test-suite"),
            wend(36_000, 0),
            sent(37_000, 0, "suite `cargo-workspace` is red: 5 tests failed"),
            step(38_000, 0, State::Testing),
            sent(39_000, 0, "merge conflict with the base"),
            step(40_000, 0, State::Testing),
            step(41_000, 0, State::Landed), // lead 40 s
            wstart(day1 + 1_000, 2, "owner"),
            wend(day1 + 4_000, 2),
            step(day1 + 5_000, 2, State::Landed), // lead 1 day + 4 s, day 2, q
            ev(
                day1 + 6_000,
                EventKind::StepFailed {
                    task: TaskId(1),
                    reason: "the step host was lost 3 times".into(),
                    class: Some(FailClass::Outside),
                    cause: None,
                },
            ),
        ];
        for e in events {
            c.feed(&e);
        }
        let rows = Rows {
            interventions: vec![
                ("answered".into(), "p".into()),
                ("answered".into(), "q".into()),
                ("retry".into(), "p".into()),
            ],
            host_losses: vec![(1, day1 + 6_000), (2, 100)],
            flaky: vec!["s::t".into(), "s::t".into(), "s::u".into()],
            open_debts: vec![("p".into(), "suite:x".into())],
            batches: vec![],
            context: vec![],
            rounds: vec![],
            diagnoses: vec![],
            ledger_runs: [("p", 5_000), ("p", 1_000), ("p", 3_000), ("q", 20_000)]
                .iter()
                .map(|(p, ms)| mason_store::LedgerRun {
                    project: p.to_string(),
                    task: 1,
                    suite: "cargo~ledger".into(),
                    ms: *ms,
                    floor_s: 120,
                    at_ms: day1,
                })
                .collect(),
            slowest: ["a", "b", "c"]
                .iter()
                .zip([4_000, 3_000, 1_000])
                .map(|(t, m)| mason_store::SlowTest {
                    project: "p".into(),
                    suite: "cargo".into(),
                    test: t.to_string(),
                    host: "marmot".into(),
                    median_ms: m,
                    runs: 3,
                    suite_total_ms: 10_000,
                })
                .collect(),
            ..Default::default()
        };
        let v = c.finish(&rows, None);
        assert_eq!(v["landed"]["total"], 2, "{v:#}");
        assert_eq!(v["landed"]["per_day"]["1970-01-01"]["p"], 1);
        assert_eq!(v["landed"]["per_day"]["1970-01-02"]["q"], 1);
        assert_eq!(v["failed"]["total"], 1);
        assert_eq!(v["failed"]["per_day"]["1970-01-02"]["p"], 1);
        assert_eq!(v["lead_time_ms"]["samples"], 2);
        assert_eq!(v["lead_time_ms"]["p90"], day1 + 4_000);
        assert_eq!(v["send_backs"]["total"], 3);
        assert_eq!(
            v["send_backs"]["by_reason"]["suite `_` is red: N tests failed"],
            2
        );
        assert_eq!(
            v["send_backs"]["by_reason"]["merge conflict with the base"],
            1
        );
        assert_eq!(v["send_backs"]["by_suite"]["cargo-workspace"], 2);
        assert_eq!(v["failures"][0]["count"], 1);
        assert_eq!(v["failures"][0]["class"], "outside");
        let w = v["waits"].as_array().unwrap();
        let ts = w.iter().find(|x| x["class"] == "test-suite").unwrap();
        assert_eq!(ts["count"], 2);
        assert_eq!(ts["total_ms"], 30_000);
        assert_eq!(ts["median_ms"], 15_000);
        let ow = w.iter().find(|x| x["class"] == "owner").unwrap();
        assert_eq!(ow["count"], 1);
        assert_eq!(v["interventions"]["total"], 3);
        assert_eq!(v["interventions"]["by_kind"]["answered"], 2);
        assert_eq!(v["host_losses"], 2);
        assert_eq!(v["flaky"]["sightings"], 3);
        assert_eq!(v["flaky"]["by_test"]["s::t"], 2);
        assert_eq!(v["open_debts"].as_array().unwrap().len(), 1);
        let slow = v["slowest_tests"].as_array().unwrap();
        let names: Vec<_> = slow.iter().map(|t| t["test"].as_str().unwrap()).collect();
        assert_eq!(names, ["a", "b", "c"]);
        assert_eq!(slow[0]["median_ms"], 4_000);
        assert_eq!(slow[0]["host"], "marmot");
        assert_eq!(slow[0]["share_percent"], 40.0);
        assert_eq!(
            v["ledger_runs"],
            json!([
                {"project": "q", "suite": "cargo~ledger", "floor_s": 120, "runs": 1,
                 "median_ms": 20_000, "max_ms": 20_000, "total_ms": 20_000},
                {"project": "p", "suite": "cargo~ledger", "floor_s": 120, "runs": 3,
                 "median_ms": 3_000, "max_ms": 5_000, "total_ms": 9_000},
            ])
        );
    }

    #[test]
    fn the_prompt_cache_section_gives_shares_and_cold_counts_and_says_what_is_not_reported() {
        let row = |task, run: u64, adapter: &str, read, create| mason_store::UsageRun {
            attempt: format!("t{task}r{run}"),
            task,
            project: "p".into(),
            step: "develop".into(),
            account: "a".into(),
            model: None,
            adapter: adapter.into(),
            input: Some(100),
            output: None,
            cache_read: read,
            cache_create: create,
            cost_usd: None,
            at: 0,
            duration_ms: 0,
        };
        let usage = vec![
            row(1, 7, "claude", Some(600), Some(300)),
            row(2, 8, "claude", Some(200), Some(200)),
            row(3, 9, "codex", Some(300), None),
        ];
        // A line from before `at` was recorded is dated by its run; the second `first` of a
        // run is a session found again.
        let text = [
            r#"{"run":7,"at":500,"kind":"first","gap_ms":0,"read":0,"write_5m":0,"write_1h":40000,"write_other":0}"#,
            r#"{"run":7,"at":600,"kind":"first","gap_ms":0,"read":40000,"write_5m":0,"write_1h":10,"write_other":0}"#,
            r#"{"run":7,"kind":"interim","gap_ms":9,"read":90000,"write_5m":0,"write_1h":500,"write_other":0}"#,
            r#"{"run":7,"at":700,"kind":"interim","gap_ms":9,"read":1000,"write_5m":0,"write_1h":95000,"write_other":0}"#,
            r#"{"run":7,"at":800,"kind":"fresh","gap_ms":9,"read":0,"write_5m":20000,"write_1h":0,"write_other":0}"#,
            r#"{"run":7,"at":9000,"kind":"final","gap_ms":9,"read":0,"write_5m":0,"write_1h":7,"write_other":0}"#,
            r#"{"run":6,"kind":"final","gap_ms":9,"read":0,"write_5m":0,"write_1h":7,"write_other":0}"#,
            "not a line",
        ]
        .join("\n");
        let started = |run| Some(if run == 6 { 1 } else { 400 });
        let turns: Vec<_> = crate::report_cache::lines_in(&text, started, (100, 1000))
            .into_iter()
            .map(|line| crate::report_cache::Turn {
                provider: "claude".into(),
                project: "p".into(),
                line,
            })
            .collect();
        let rows = Rows {
            cache_usage: usage,
            cache_turns: turns,
            ..Default::default()
        };
        let v = Collector::new(100, 1000).finish(&rows, None);
        assert_eq!(
            v["prompt_cache"],
            json!([
                {"provider": "claude", "project": "p", "read_share_percent": 53.3,
                 "tokens_written": 500,
                 "resumes": {"warm": 1, "cold": 1, "cold_rewritten": 95000, "fresh": 1},
                 "first_turn": {"sessions": 2, "avg_written": 30000}},
                {"provider": "codex", "project": "p", "read_share_percent": 75.0,
                 "tokens_written": null, "resumes": null, "first_turn": null},
            ])
        );
        let other = Collector::new(100, 1000).finish(&rows, Some("q"));
        assert_eq!(other["prompt_cache"], json!([]));
    }
}
