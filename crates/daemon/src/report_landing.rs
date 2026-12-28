// SPDX-License-Identifier: GPL-3.0-or-later

//! The `landing` section of `mason report` (s3759): where land-step time goes, by batch step,
//! suite and red outcome. It only adds up what the store already holds and no verdict reads it.
//! It runs inside [`crate::report::report`], so on the rollup thread.

use mason_core::introspect::median;
use mason_core::landing_step::PostLandEnd;
use mason_core::landing_step::StepId;
use mason_protocol::{BatchSuiteRun, RedTest};
use mason_store::{BatchStepRow, PostlandRun, Store};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The rows that are not a batch step: no step covers the time, the batch open then has no
/// stored steps, or no batch of the project was open.
const NO_STEP: &str = "no_step";
const NOT_RECORDED: &str = "not_recorded";
const NO_BATCH: &str = "no_batch";

/// One run of a task's land step, clipped to the report's window.
#[derive(Clone, Debug)]
pub struct LandStep {
    pub project: String,
    pub task: u64,
    pub from: u64,
    pub to: u64,
}

/// What the store holds about one batch that was open in the window.
#[derive(Clone, Debug, Default)]
pub struct BatchObs {
    id: u64,
    project: String,
    at: u64,
    /// When it closed; `None` while it is open (it counts up to now).
    end: Option<u64>,
    phase: String,
    /// The tasks it was formed with, less those deferred to the next batch.
    members: BTreeSet<u64>,
    steps: Vec<BatchStepRow>,
    suites: Vec<BatchSuiteRun>,
    reds: Vec<RedTest>,
}

/// The batches that were open at some time in `[from, to)`.
pub fn read(store: &Store, project: Option<&str>, from: u64, to: u64) -> Vec<BatchObs> {
    let live: BTreeSet<u64> = store
        .batches_with_open_step()
        .unwrap_or_default()
        .into_iter()
        .collect();
    store
        .batches(project, u32::MAX)
        .unwrap_or_default()
        .into_iter()
        .filter(|b| b.at < to)
        .filter_map(|b| {
            let may_be_open = live.contains(&b.id);
            if !may_be_open && b.finished_at.is_some_and(|f| f < from) {
                return None;
            }
            let steps = store.batch_steps(b.id).unwrap_or_default();
            let end = batch_end(&b.phase, b.finished_at, &steps, may_be_open);
            if end.is_some_and(|e| e < from) {
                return None;
            }
            let deferred = deferred_in(&b.note);
            Some(BatchObs {
                id: b.id,
                at: b.at,
                end,
                members: b
                    .tasks
                    .split(',')
                    .filter_map(|t| t.trim().parse().ok())
                    .filter(|t| !deferred.contains(t))
                    .collect(),
                steps,
                suites: crate::batch_suite::read(store, b.id),
                reds: crate::batch_red_tests::read(store, b.id),
                project: b.project,
                phase: b.phase,
            })
        })
        .collect()
}

/// When a batch closed; `None` while it is open. A landed batch is closed when it finished,
/// whatever its post-land step still does (#3878): nothing waits behind that run. Any other
/// finished batch with a step open is still live.
fn batch_end(
    phase: &str,
    finished_at: Option<u64>,
    steps: &[BatchStepRow],
    open_step: bool,
) -> Option<u64> {
    let finished = finished_at?;
    let post = StepId::PostLand.id();
    let after = |s: &BatchStepRow| s.step == post || s.step == StepId::Ended.id();
    let landed = phase == "landed" && steps.iter().any(|s| s.step == post);
    if open_step && !(landed && steps.iter().all(|s| s.left_at.is_some() || after(s))) {
        return None;
    }
    Some(
        steps
            .iter()
            .filter(|s| !(landed && after(s)))
            .filter_map(|s| s.left_at)
            .fold(finished, u64::max),
    )
}

/// The tasks a batch's note says were deferred to the next batch: `#N (` in that part (a
/// batch-mate named in `conflicts with #M in` is not followed by a bracket).
fn deferred_in(note: &str) -> BTreeSet<u64> {
    let Some((_, rest)) = note.split_once("deferred to the next batch: ") else {
        return BTreeSet::new();
    };
    let part = rest.split("; ").next().unwrap_or(rest);
    part.split('#')
        .skip(1)
        .filter_map(|s| {
            let (id, after) = s.split_once(' ')?;
            after.starts_with('(').then(|| id.parse().ok()).flatten()
        })
        .collect()
}

/// Land time of one row, in the task's own batch and waiting behind another.
#[derive(Clone, Copy, Default)]
struct Split {
    own: u64,
    behind: u64,
    /// Time in neither column (no batch open).
    other: u64,
}

#[derive(Default)]
struct Times {
    rows: BTreeMap<String, Split>,
    /// Time in a finished batch that did not land, and in a batch still open.
    not_landed: u64,
    open: u64,
}

impl Times {
    /// Split one land step over the batches of its project.
    fn add(&mut self, land: &LandStep, batches: &[&BatchObs], now: u64) {
        let end = |b: &BatchObs| b.end.unwrap_or(now);
        let near: Vec<&BatchObs> = batches
            .iter()
            .copied()
            .filter(|b| b.at < land.to && end(b) > land.from)
            .collect();
        // Every time at which the answer can change.
        let mut cuts = BTreeSet::from([land.from, land.to]);
        for b in &near {
            cuts.extend([b.at, end(b)]);
            for s in &b.steps {
                cuts.extend([s.entered_at, s.left_at.unwrap_or_else(|| end(b))]);
            }
        }
        let cuts: Vec<u64> = cuts
            .into_iter()
            .filter(|t| (land.from..=land.to).contains(t))
            .collect();
        for w in cuts.windows(2) {
            let (t, ms) = (w[0], w[1] - w[0]);
            let open = || near.iter().copied().filter(|b| b.at <= t && t < end(b));
            let own = open()
                .filter(|b| b.members.contains(&land.task))
                .max_by_key(|b| (b.at, b.id));
            let Some(b) = own.or_else(|| open().min_by_key(|b| (b.at, b.id))) else {
                self.rows.entry(NO_BATCH.into()).or_default().other += ms;
                continue;
            };
            let step = if b.steps.is_empty() {
                NOT_RECORDED
            } else {
                b.steps
                    .iter()
                    .rev()
                    .find(|s| {
                        s.outcome != "skipped"
                            && s.step != StepId::Ended.id()
                            && s.entered_at <= t
                            && t < s.left_at.unwrap_or_else(|| end(b))
                    })
                    .map_or(NO_STEP, |s| s.step.as_str())
            };
            let row = self.rows.entry(step.into()).or_default();
            if own.is_some() {
                row.own += ms;
            } else {
                row.behind += ms;
            }
            if b.end.is_none() {
                self.open += ms;
            } else if b.phase != "landed" {
                self.not_landed += ms;
            }
        }
    }
}

/// The batch steps in their order, then any other stored name, then the rows of no step.
fn row_rank(step: &str) -> (usize, usize) {
    match step {
        NO_STEP => (2, 0),
        NOT_RECORDED => (2, 1),
        NO_BATCH => (2, 2),
        s => StepId::ALL
            .iter()
            .position(|i| i.id() == s)
            .map_or((1, 0), |i| (0, i)),
    }
}

fn land_json(lands: &[&LandStep], batches: &[&BatchObs], now: u64) -> Value {
    let mut times = Times::default();
    for l in lands {
        times.add(l, batches, now);
    }
    let lengths: Vec<u64> = lands.iter().map(|l| l.to - l.from).collect();
    let total: u64 = lengths.iter().sum();
    let n = lengths.len() as u64;
    let mean = |ms: u64| ms.checked_div(n);
    let mut names: Vec<&String> = times.rows.keys().collect();
    names.sort_by_key(|s| (row_rank(s), s.as_str()));
    let rows: Vec<Value> = names
        .into_iter()
        .map(|step| {
            let s = times.rows[step];
            let all = s.own + s.behind + s.other;
            json!({"step": step, "own_ms": s.own, "behind_ms": s.behind, "total_ms": all,
                   "mean_own_ms": mean(s.own), "mean_behind_ms": mean(s.behind),
                   "mean_total_ms": mean(all)})
        })
        .collect();
    let share = |ms: u64| (total > 0).then(|| (ms as f64 * 1000.0 / total as f64).round() / 10.0);
    json!({
        "count": n, "total_ms": total, "mean_ms": mean(total),
        "median_ms": (n > 0).then(|| median(lengths.clone())),
        "rows": rows,
        "not_landed_ms": times.not_landed, "not_landed_percent": share(times.not_landed),
        "open_batch_ms": times.open,
    })
}

/// Per suite and host: the segments and each stored phase's total and median time.
fn suites_json(batches: &[&BatchObs]) -> Value {
    let mut by: BTreeMap<(&str, &str), BTreeMap<&str, Vec<u64>>> = BTreeMap::new();
    for run in batches.iter().flat_map(|b| &b.suites) {
        for s in &run.segments {
            by.entry((&run.suite, &s.host))
                .or_default()
                .entry(&s.phase)
                .or_default()
                .push(s.duration_ms);
        }
    }
    by.into_iter()
        .map(|((suite, host), phases)| {
            let segments: usize = phases.values().map(Vec::len).sum();
            let phases: serde_json::Map<String, Value> = phases
                .into_iter()
                .map(|(phase, ms)| {
                    let v = json!({"segments": ms.len(), "total_ms": ms.iter().sum::<u64>(),
                                   "median_ms": median(ms.clone())});
                    (phase.to_string(), v)
                })
                .collect();
            json!({"suite": suite, "host": (!host.is_empty()).then_some(host),
                   "segments": segments, "phases": phases})
        })
        .collect()
}

/// How a red test ended. `excused` is one set aside for another reason than the base
/// (quarantined, or a test the base does not have).
fn outcome_of(t: &RedTest) -> &'static str {
    match (t.outcome.as_str(), t.base.as_str()) {
        ("parked", _) => "parked",
        ("flaky", _) => "flaky",
        ("warned", _) => "warned",
        (_, "red") => "base_red",
        ("excused", _) => "excused",
        _ => "unresolved",
    }
}

fn reds_json(batches: &[&BatchObs]) -> Value {
    let mut by: BTreeMap<&str, (u64, BTreeSet<u64>)> = [
        "flaky",
        "base_red",
        "parked",
        "excused",
        "warned",
        "unresolved",
    ]
    .into_iter()
    .map(|k| (k, Default::default()))
    .collect();
    for b in batches {
        for t in &b.reds {
            let e = by.entry(outcome_of(t)).or_default();
            e.0 += 1;
            e.1.insert(b.id);
        }
    }
    let mut out: serde_json::Map<String, Value> = by
        .into_iter()
        .map(|(k, (tests, ids))| (k.into(), json!({"tests": tests, "batches": ids.len()})))
        .collect();
    // A pass on another host or OS is weak evidence that a test is flaky (#3876).
    let elsewhere = batches
        .iter()
        .flat_map(|b| &b.reds)
        .filter(|t| t.rerun_system == "other" && (t.rerun == "passed" || t.outcome == "flaky"))
        .count();
    out.insert("passed_on_another_system".into(), json!(elsewhere));
    out.insert(
        "batches_with_reds".into(),
        json!(batches.iter().filter(|b| !b.reds.is_empty()).count()),
    );
    Value::Object(out)
}

/// The project's post-land runs by how they ended, and the batches still in `post_land`.
fn post_land_json(project: &str, runs: &[PostlandRun], batches: &[&BatchObs]) -> Value {
    let of: Vec<&PostlandRun> = runs.iter().filter(|r| r.project == project).collect();
    let mut out = serde_json::Map::new();
    out.insert("runs".into(), json!(of.len()));
    for word in PostLandEnd::WORDS {
        let n = of.iter().filter(|r| r.outcome == word).count();
        out.insert(word.into(), json!(n));
    }
    let post = StepId::PostLand.id();
    let open = batches
        .iter()
        .filter(|b| {
            b.steps
                .iter()
                .any(|s| s.step == post && s.left_at.is_none())
        })
        .count();
    out.insert("open".into(), json!(open));
    Value::Object(out)
}

/// The section: one entry per project that had a land step or a batch in the window.
pub fn section(
    lands: &[LandStep],
    batches: &[BatchObs],
    post_land: &[PostlandRun],
    project: Option<&str>,
    now: u64,
) -> Value {
    let names: BTreeSet<&str> = lands
        .iter()
        .map(|l| l.project.as_str())
        .chain(batches.iter().map(|b| b.project.as_str()))
        .chain(post_land.iter().map(|r| r.project.as_str()))
        .filter(|p| project.is_none_or(|x| x == *p))
        .collect();
    let by: serde_json::Map<String, Value> = names
        .into_iter()
        .map(|p| {
            let lands: Vec<&LandStep> = lands.iter().filter(|l| l.project == p).collect();
            let of: Vec<&BatchObs> = batches.iter().filter(|b| b.project == p).collect();
            let v = json!({
                "land_steps": land_json(&lands, &of, now),
                "batches": {
                    "total": of.len(),
                    "steps_not_recorded": of.iter().filter(|b| b.steps.is_empty()).count(),
                    "segments_not_recorded": of
                        .iter()
                        .filter(|b| b.suites.iter().all(|r| r.segments.is_empty()))
                        .count(),
                },
                "suites": suites_json(&of),
                "red_tests": reds_json(&of),
                "post_land": post_land_json(p, post_land, &of),
            });
            (p.to_string(), v)
        })
        .collect();
    Value::Object(by)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(step: StepId, entered_at: u64, left_at: Option<u64>) -> BatchStepRow {
        BatchStepRow {
            batch: 1,
            step: step.id().into(),
            round: 1,
            entered_at,
            left_at,
            outcome: String::new(),
        }
    }

    #[test]
    fn a_landed_batchs_post_land_step_takes_no_waiting_time() {
        for left in [None, Some(90)] {
            let steps = vec![
                step(StepId::Promoting, 0, Some(10)),
                step(StepId::PostLand, 10, left),
            ];
            let end = batch_end("landed", Some(10), &steps, left.is_none());
            assert_eq!(end, Some(10), "post_land left at {left:?}");
            let batch = BatchObs {
                id: 1,
                end,
                steps,
                phase: "landed".into(),
                ..Default::default()
            };
            let land = LandStep {
                project: String::new(),
                task: 7,
                from: 0,
                to: 100,
            };
            let mut times = Times::default();
            times.add(&land, &[&batch], 100);
            assert!(!times.rows.contains_key(StepId::PostLand.id()));
            assert_eq!(times.rows[NO_BATCH].other, 90);
        }
        // A batch that has not finished stays open.
        assert_eq!(batch_end("promoting", None, &[], true), None);
    }
}
