// SPDX-License-Identifier: GPL-3.0-or-later

//! The speed regression detector (task 2268, decision 2070): the daily pass of the
//! introspection cycle that keeps MASON's timing history, rolls it up by day, and files a
//! `slowdown` finding for a series that got slower in the last 24 h.
//!
//! - The timing tables' own writers already add a sample for each suite run, suite phase,
//!   GitHub pickup and ended wait (`mason_store::timings`). This pass adds the series that have
//!   no table: task lead time and step durations from the event log, landing batches and their
//!   phases, and the daemon's own CPU share (the CPU history) and resident memory.
//! - The detector itself is pure (`mason_core::introspect::slowdowns`); this module reads and
//!   writes the store, gathers the changes near a slowdown's start as candidate causes, and
//!   files each finding through `introspect::file_finding`, so the duplicate, evidence and cap
//!   rules apply.

use crate::daemon::Daemon;
use mason_core::introspect::*;
use mason_core::*;
use mason_engine::{reduce_in_place, World};
use mason_store::FindingRow;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const DAY_MS: u64 = 24 * HOUR_MS;
/// The days of rollups the pipeline review's `timings.json` carries.
pub const FACT_DAYS: u64 = 14;
/// The daemon's own series are kept under no project; their findings go to MASON's own.
const DAEMON_SERIES: [&str; 2] = ["daemon_cpu", "daemon_rss"];

fn step_key(s: State) -> Option<&'static str> {
    match s {
        State::Exploring => Some("explore"),
        State::Developing => Some("develop"),
        State::Testing => Some("test"),
        State::Review => Some("review"),
        State::Landing => Some("land"),
        _ => None,
    }
}

fn priority_key(p: Priority) -> &'static str {
    match p {
        Priority::Urgent => "urgent",
        Priority::High => "high",
        Priority::Normal => "normal",
        Priority::Low => "low",
    }
}

fn short(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{t}...")
    } else {
        t
    }
}

fn sample(at: u64, project: &str, series: &str, key: &str, value: u64) -> TimingSample {
    TimingSample {
        at,
        project: project.into(),
        series: series.into(),
        key: key.into(),
        value,
    }
}

/// What one read of the event log gives: samples with their sources, and changes.
#[derive(Default)]
pub struct FromLog {
    pub samples: Vec<(String, TimingSample)>,
    pub changes: Vec<Change>,
}

/// Feed events one by one (so a test can feed them without a daemon): lead times and step
/// durations that ended at or after `from`, MASON's own landed tasks and the heat holds.
pub struct LogReader {
    w: World,
    from: u64,
    self_name: Option<String>,
    admitted: BTreeMap<u64, u64>,
    heat_hours: BTreeSet<u64>,
    out: FromLog,
}

impl LogReader {
    pub fn new(from: u64, self_name: Option<String>) -> Self {
        LogReader {
            w: World::new(),
            from,
            self_name,
            admitted: BTreeMap::new(),
            heat_hours: BTreeSet::new(),
            out: FromLog::default(),
        }
    }

    pub fn feed(&mut self, event: &Event) {
        let at = event.at.0;
        let w = &self.w;
        let project_of = |t: &TaskId| {
            w.tasks
                .get(t)
                .and_then(|x| w.projects.get(&x.project))
                .map(|p| p.name.clone())
                .unwrap_or_default()
        };
        if let EventKind::Admitted {
            task,
            entry: Some(_),
        } = &event.kind
        {
            self.admitted.entry(task.0).or_insert(at);
        }
        if at >= self.from {
            match &event.kind {
                EventKind::WaitStarted { class: Some(c), .. }
                    if c == "thermal" && self.heat_hours.insert(at / HOUR_MS) =>
                {
                    self.out.changes.push(Change {
                        at,
                        kind: "heat_hold".into(),
                        what: "work waited on the heat hold".into(),
                    });
                }
                EventKind::StepSucceeded {
                    task,
                    next:
                        Some(Next {
                            state: State::Landed,
                            ..
                        }),
                } => {
                    if let (Some(t), Some(adm)) = (w.tasks.get(task), self.admitted.get(&task.0)) {
                        let p = project_of(task);
                        self.out.samples.push((
                            format!("lead:{}", task.0),
                            sample(
                                at,
                                &p,
                                "lead_time",
                                priority_key(t.priority),
                                at.saturating_sub(*adm),
                            ),
                        ));
                        if self.self_name.as_deref() == Some(p.as_str()) {
                            self.out.changes.push(Change {
                                at,
                                kind: "landed".into(),
                                what: format!("#{} {}", task.0, short(&t.title, 80)),
                            });
                        }
                    }
                }
                _ => {}
            }
            if let EventKind::StepSucceeded { task, .. }
            | EventKind::SentBack { task, .. }
            | EventKind::StepFailed { task, .. }
            | EventKind::ExplorationRequested { task, .. } = &event.kind
            {
                if let Some(run) = w.open_run(*task).and_then(|id| w.step_runs.get(&id)) {
                    if let Some(k) = step_key(run.step) {
                        self.out.samples.push((
                            format!("step:{}:{}", task.0, run.id.0),
                            sample(
                                at,
                                &project_of(task),
                                "step",
                                k,
                                at.saturating_sub(run.started_at.0),
                            ),
                        ));
                    }
                }
            }
        }
        let _ = reduce_in_place(&mut self.w, event);
    }

    pub fn finish(self) -> FromLog {
        self.out
    }
}

fn from_log(d: &Daemon, from: u64, self_name: Option<String>) -> FromLog {
    let mut r = LogReader::new(from, self_name);
    let mut after = 0u64;
    while let Ok(batch) = d.store.read_since(after, 5000) {
        if batch.is_empty() {
            break;
        }
        for se in batch {
            after = se.seq;
            r.feed(&se.event);
        }
    }
    r.finish()
}

/// Landing batches that finished in the window: the whole batch, and each phase.
fn batches(d: &Daemon, from: u64, to: u64) -> Vec<(String, TimingSample)> {
    let mut out = vec![];
    for (id, project, started, finished) in d
        .store
        .batches_finished_between(from, to)
        .unwrap_or_default()
    {
        out.push((
            format!("batch:{id}"),
            sample(
                finished,
                &project,
                "batch",
                "total",
                finished.saturating_sub(started),
            ),
        ));
        let phases = d.store.batch_phase_rows(id).unwrap_or_default();
        for (i, ph) in phases.iter().enumerate() {
            let end = phases.get(i + 1).map_or(finished, |n| n.at);
            if end > ph.at {
                out.push((
                    format!("batch:{id}:{i}"),
                    sample(end, &project, "batch_phase", &ph.phase, end - ph.at),
                ));
            }
        }
    }
    out
}

/// The daemon's CPU share of each minute in the CPU history (the last 24 h).
fn cpu(d: &Daemon, now: u64) -> Vec<(String, TimingSample)> {
    d.cpu_history(now, DAY_MS)
        .points
        .iter()
        .filter(|p| p.at_ms % 60_000 == 0)
        .map(|p| {
            let v: u64 = p
                .shares
                .iter()
                .filter(|s| s.kind == "masond")
                .map(|s| u64::from(s.permille))
                .sum();
            (
                format!("cpu:{}", p.at_ms),
                sample(p.at_ms, "", "daemon_cpu", "masond", v),
            )
        })
        .collect()
}

/// The daemon's resident memory now, at most one sample an hour.
fn rss(now: u64) -> Vec<(String, TimingSample)> {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output();
    let kib = out
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    kib.map(|k| {
        (
            format!("rss:{}", now / HOUR_MS),
            sample(now, "", "daemon_rss", "masond", k),
        )
    })
    .into_iter()
    .collect()
}

/// Changes in `[from, to]` besides those read off the log: daemon takeovers, config edits and
/// gates and pauses (the owner's interventions), noted reloads and placement-mode changes,
/// node pairings.
fn changes(d: &Daemon, from: u64, to: u64, mut out: Vec<Change>) -> Vec<Change> {
    let inside = |at: u64| at >= from && at <= to;
    for t in d.store.takeovers(1000).unwrap_or_default() {
        if inside(t.at_ms) {
            out.push(Change {
                at: t.at_ms,
                kind: "takeover".into(),
                what: format!(
                    "masond {} to {} ({}, takeovers row {})",
                    short(&t.from_sha, 9),
                    short(&t.to_sha, 9),
                    t.kind,
                    t.id
                ),
            });
        }
    }
    for r in d.store.interventions(from).unwrap_or_default() {
        if inside(r.at)
            && matches!(
                r.kind.as_str(),
                "override" | "gate" | "update_now" | "pause" | "resume"
            )
        {
            out.push(Change {
                at: r.at,
                kind: r.kind.clone(),
                what: short(&r.detail, 120),
            });
        }
    }
    out.extend(d.store.changes_between(from, to).unwrap_or_default());
    for n in d.store.list_nodes().unwrap_or_default() {
        if inside(n.paired_at) {
            out.push(Change {
                at: n.paired_at,
                kind: "node_paired".into(),
                what: n.name.clone(),
            });
        }
    }
    out.sort_by_key(|c| c.at);
    out
}

/// The changes recorded from 3 h before a slowdown's `start` to 1 h after it, nearest first
/// kept (the detector's own candidate list), for the investigation of task 2270.
pub fn candidates_near(d: &Daemon, start: u64, now: u64) -> Vec<Change> {
    let from = start.saturating_sub(CAUSE_BEFORE_MS);
    let self_name = crate::proposals::self_project(d).map(|(_, c)| c.id.clone());
    let log = from_log(d, from, self_name);
    let all = changes(d, from, now, log.changes);
    candidates(&all, start)
}

/// What one pass did.
#[derive(Default, Debug)]
pub struct Pass {
    pub added: u64,
    pub found: u64,
    pub filed: Vec<u64>,
    pub skipped: u64,
    pub refused: Vec<String>,
}

/// Keep the timing history, roll it up, and file what got slower. Run by the daily cycle.
pub fn pass(d: &Arc<Daemon>, now: u64) -> Pass {
    let mut p = Pass::default();
    let from = now.saturating_sub((BASELINE_DAYS + 1) * DAY_MS);
    let self_name = crate::proposals::self_project(d).map(|(_, c)| c.id.clone());
    let log = from_log(d, from, self_name.clone());
    let mut rows = log.samples;
    rows.extend(batches(d, from, now));
    rows.extend(cpu(d, now));
    rows.extend(rss(now));
    p.added = d.store.add_timing_samples(&rows).unwrap_or(0);
    let day0 = (now / DAY_MS).saturating_sub(FACT_DAYS) * DAY_MS;
    let samples = d
        .store
        .timing_samples_between(day0, now)
        .unwrap_or_default();
    let _ = d.store.put_timing_rollups(&rollups(&samples));
    let _ = d
        .store
        .prune_timing_samples(now.saturating_sub(mason_store::timings::SAMPLE_KEEP_MS));

    let changes = changes(d, from, now, log.changes);
    let closed = d.store.findings().unwrap_or_default();
    let names: BTreeSet<&str> = samples.iter().map(|s| s.project.as_str()).collect();
    for name in names {
        let owner = if name.is_empty() {
            self_name.clone()
        } else {
            Some(name.to_string())
        };
        let Some(owner) = owner else { continue };
        let Some(pc) = d.project_id_by_name(&owner).and_then(|pid| d.project(pid)) else {
            continue;
        };
        let cfg = pc.introspect();
        if !cfg.enabled {
            continue;
        }
        let mine: Vec<TimingSample> = samples
            .iter()
            .filter(|s| s.project == name)
            .cloned()
            .collect();
        for s in slowdowns(&mine, now, &cfg.th) {
            p.found += 1;
            let f = slowdown_finding(
                &owner,
                &s,
                &candidates(&changes, s.start),
                &cfg.th,
                crate::localtime::offset_min_at(s.start),
            );
            let same = |r: &&FindingRow| {
                r.project == f.project && r.rule == f.rule && r.subject == f.subject
            };
            // A fix that did not help is reported, not filed again; one that landed after this
            // started is judged by the close-the-loop pass, not filed over.
            let didnt_help = closed
                .iter()
                .filter(same)
                .max_by_key(|r| r.id)
                .is_some_and(|r| r.verdict == "didnt_help");
            // A false alarm the owner marked on the investigation's card stays closed.
            let false_alarm = closed
                .iter()
                .filter(same)
                .any(|r| r.verdict == "false_alarm" && r.closed_at >= s.start);
            // `no_change` (task 2269) does not block: the slowdown is still there and its
            // investigation may be started again.
            if didnt_help
                || false_alarm
                || closed
                    .iter()
                    .filter(same)
                    .any(|r| r.landed_at > s.start && r.verdict != "no_change")
            {
                p.skipped += 1;
                continue;
            }
            match crate::introspect::file_finding(d, f, &Stats::default()) {
                Ok(Some(t)) => {
                    p.filed.push(t.0);
                    // Task 2270: a read-only session looks into why (once per series and key).
                    if pc.diagnose {
                        if let Some(row) = d
                            .store
                            .findings()
                            .unwrap_or_default()
                            .into_iter()
                            .find(|r| r.task == t.0 && r.rule == "slowdown")
                        {
                            if let Err(why) = crate::diagcause::start_slowdown(d, &row) {
                                tracing::debug!(
                                    finding = row.id,
                                    "no slowdown investigation: {why}"
                                );
                            }
                        }
                    }
                }
                Ok(None) => p.skipped += 1,
                Err(why) => p.refused.push(why),
            }
        }
    }
    p
}

/// The values of a finding's series (`series:key`, `*` for every key) in `[from, to]`, for the
/// close-the-loop pass.
pub fn durations(d: &Daemon, f: &FindingRow, from: u64, to: u64) -> Vec<u64> {
    let Some((series, key)) = f.subject.split_once(':') else {
        return vec![];
    };
    let project = if DAEMON_SERIES.contains(&series) {
        ""
    } else {
        f.project.as_str()
    };
    d.store
        .timing_samples_between(from, to)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.project == project && s.series == series && (key == "*" || s.key == key))
        .map(|s| s.value)
        .collect()
}

/// `timings.json` of the pipeline review: the last [`FACT_DAYS`] days of rollups of the
/// projects it covers (and the daemon's own), the series, and the open slowdown findings.
pub fn facts(d: &Daemon, now: u64, about: &dyn Fn(&str) -> bool) -> Value {
    let day0 = (now / DAY_MS).saturating_sub(FACT_DAYS) * DAY_MS;
    let rollups: Vec<Value> = d
        .store
        .timing_rollups_since(day0)
        .unwrap_or_default()
        .iter()
        .filter(|r| about(&r.project) && !r.series.starts_with(NODE_SERIES_PREFIX))
        .map(|r| {
            json!({
                "day": r.day, "date": utc_minute(r.day).chars().take(10).collect::<String>(),
                "project": r.project, "series": r.series, "key": r.key, "n": r.n,
                "median": r.median, "p90": r.p90, "sum": r.sum,
            })
        })
        .collect();
    let series: Vec<Value> = TIMING_SERIES
        .iter()
        .map(|(name, unit, pooled, key)| json!({"name": name, "unit": unit, "mix_can_move": pooled, "key": key}))
        .collect();
    let open: Vec<Value> = d
        .store
        .findings()
        .unwrap_or_default()
        .iter()
        .filter(|f| f.rule == "slowdown" && f.verdict.is_empty() && about(&f.project))
        .map(crate::introspect::finding_json)
        .collect();
    json!({"series": series, "rollups": rollups, "open_slowdowns": open})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(at: u64, kind: EventKind) -> Event {
        Event {
            at: Timestamp(at),
            kind,
        }
    }

    #[test]
    fn step_keys_and_priorities_have_short_names() {
        assert_eq!(step_key(State::Testing), Some("test"));
        assert_eq!(step_key(State::Landing), Some("land"));
        assert_eq!(step_key(State::Queued), None);
        assert_eq!(priority_key(Priority::High), "high");
    }

    #[test]
    fn heat_holds_are_noted_once_an_hour() {
        let mut r = LogReader::new(0, None);
        for at in [10, 20, HOUR_MS + 5] {
            r.feed(&ev(
                at,
                EventKind::WaitStarted {
                    task: TaskId(1),
                    on: "heat".into(),
                    class: Some("thermal".into()),
                },
            ));
        }
        let out = r.finish();
        assert_eq!(out.changes.len(), 2);
        assert_eq!(out.changes[0].kind, "heat_hold");
    }
}
