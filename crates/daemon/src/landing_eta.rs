// SPDX-License-Identifier: GPL-3.0-or-later

//! When landing batches and queued tasks finish (#3010): the suites' estimates by pick band
//! ([`crate::placetimes`]), the landing tail and the cost of a red round from recent batches'
//! step entries, put together by the pure rules in `mason_core::landing_eta`. Reads the store
//! and the step entries; landing itself is not touched.

use crate::daemon::Daemon;
use crate::placetimes;
use mason_core::landing_eta::{self as eta, SuiteState};
use mason_core::landing_step::{Entry, StepId};
use mason_protocol::BatchSuiteProgress;
use mason_store::BatchRow;
use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

/// How many recent batches the tail, the red-round cost and the batch length come from.
const HISTORY: u32 = 40;

/// A batch's estimate as the views show it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchEstimate {
    /// Time left if every round from here is green; `None`: no estimate.
    pub green_ms: Option<u64>,
    /// What each red round adds.
    pub red_round_ms: Option<u64>,
    /// "lands ~07:25 if green, +~40 min per red round".
    pub text: String,
}

/// The step entries of the project's recent batches, per batch, oldest batch first.
fn history(d: &Daemon, project: &str, except: u64) -> Vec<Vec<Entry>> {
    let rows = d
        .store
        .project_batch_steps(project, HISTORY)
        .unwrap_or_default();
    let mut by: BTreeMap<u64, Vec<mason_store::BatchStepRow>> = BTreeMap::new();
    for r in rows {
        if r.batch != except {
            by.entry(r.batch).or_default().push(r);
        }
    }
    by.into_values()
        .map(|v| crate::landing::step_entries(&v))
        .collect()
}

/// The p50-p90 range of `suite` for a run of `picked` tests on `place` (the place text of a
/// suite's progress: "GitHub", a node's name, "this Mac", "a node"): the host named, else the
/// first host with a range.
fn suite_range(
    d: &Daemon,
    project: &str,
    suite: &str,
    place: &str,
    picked: u64,
) -> Option<placetimes::Range> {
    let band = placetimes::band_of(picked);
    let nodes = d.nodes.snapshot().0;
    let named: Option<String> = if place == "GitHub" {
        Some(placetimes::GITHUB.to_string())
    } else {
        nodes
            .iter()
            .find(|n| n.name == place)
            .map(|n| n.nid.clone())
    };
    let hosts: Vec<String> = match named {
        Some(h) => vec![h],
        None if place == "this Mac" => vec![],
        None => std::iter::once(placetimes::GITHUB.to_string())
            .chain(nodes.iter().map(|n| n.nid.clone()))
            .collect(),
    };
    hosts
        .iter()
        .find_map(|h| placetimes::range(&placetimes::samples(d, project, suite, h), band))
}

/// How many tests the batch's latest round picked for `suite`: 0 for the whole suite or when
/// the plan has recorded nothing; `None` for a narrowed pick not yet counted.
fn picked_of(d: &Daemon, batch: u64, suite: &str) -> Option<u64> {
    crate::batch_suite::read(&d.store, batch)
        .into_iter()
        .rfind(|r| r.suite == suite)
        .map_or(Some(0), |r| placetimes::picked_from_scope(&r.scope))
}

fn clock(ms: u64) -> String {
    crate::update::clock_at(ms)
}

/// The words for an estimate. Pure.
pub fn text(now_ms: u64, red: bool, green_ms: Option<u64>, red_round_ms: Option<u64>) -> String {
    let Some(g) = green_ms else {
        return String::new();
    };
    let mut t = format!(
        "lands ~{} if {}",
        clock(now_ms.saturating_add(g)),
        if red {
            "the next round is green"
        } else {
            "green"
        }
    );
    if let Some(r) = red_round_ms {
        t.push_str(&format!(", +~{} per red round", eta::span_text(r)));
    }
    t
}

static FIRST_SEEN: Mutex<Option<HashSet<(std::path::PathBuf, u64)>>> = Mutex::new(None);

/// Keep the first green estimate of a live batch next to what it later turns out to be.
fn note_first(d: &Daemon, batch: u64, now: u64, finish: u64) {
    let mut g = FIRST_SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if g.get_or_insert_with(HashSet::new)
        .insert((d.cfg.data_dir.clone(), batch))
    {
        let _ = d.store.put_batch_eta_first(batch, now, finish);
    }
}

/// The estimate for a live batch, `None` for a finished one. `suites` are what its suites are
/// doing now (the batch line's `suites`). A suite with no estimate for its kind of run is
/// left out; with none left there is no estimate. Reads only (but keeps the first green
/// estimate of the batch for the calibration).
pub fn for_batch(
    d: &Daemon,
    b: &BatchRow,
    entries: &[Entry],
    suites: &[BatchSuiteProgress],
    now: u64,
) -> Option<BatchEstimate> {
    let estimate = estimate_batch(d, b, entries, suites, now)?;
    if !matches!(b.phase.as_str(), "red" | "fixing") {
        if let Some(g) = estimate.green_ms {
            note_first(d, b.id, now, now.saturating_add(g));
        }
    }
    Some(estimate)
}

/// The same forecast without recording a calibration sample.
pub(crate) fn estimate_batch(
    d: &Daemon,
    b: &BatchRow,
    entries: &[Entry],
    suites: &[BatchSuiteProgress],
    now: u64,
) -> Option<BatchEstimate> {
    if b.finished_at.is_some() {
        return None;
    }
    let hist = history(d, &b.project, b.id);
    let medians = eta::step_medians(&hist);
    let red_round_ms = eta::red_round_median(&hist);
    let red = matches!(b.phase.as_str(), "red" | "fixing");
    let tail_left = eta::tail_ms(&eta::entered_tail(entries), &medians);
    let tail_full = eta::tail_ms(&[], &medians);
    let cur = mason_core::landing_step::current(entries);
    let past_suites = cur.is_some_and(|c| {
        matches!(
            c.step,
            StepId::Fast | StepId::Ci | StepId::WaitingAhead | StepId::Promoting | StepId::PostLand
        )
    });
    // Every configured suite as a round not yet started sees it.
    let configured: Vec<(String, String)> = d
        .project_id_by_name(&b.project)
        .map(|pid| {
            d.current_def(pid)
                .testing
                .suites
                .iter()
                .map(|s| (s.name.clone(), String::new()))
                .collect()
        })
        .unwrap_or_default();
    let state_of = |name: &str, place: &str, elapsed: Option<u64>| -> Option<SuiteState> {
        let r = suite_range(d, &b.project, name, place, picked_of(d, b.id, name)?)?;
        Some(SuiteState {
            elapsed_ms: elapsed,
            p50_ms: Some(r.p50_ms),
            wait_ms: r.wait_ms,
        })
    };
    let full_round: Vec<SuiteState> = configured
        .iter()
        .filter_map(|(n, p)| state_of(n, p, None))
        .collect();
    let in_suites = cur.filter(|c| c.step == StepId::Suites);
    let running: Vec<SuiteState> = match in_suites {
        Some(c) if !suites.is_empty() => suites
            .iter()
            .filter_map(|s| {
                let started = s.waiting.is_empty() && !s.activity.contains("waiting");
                let elapsed = started.then(|| now.saturating_sub(c.entered_ms));
                state_of(&s.name, &s.place, elapsed)
            })
            .collect(),
        _ => full_round.clone(),
    };
    let green_ms = if past_suites && !red {
        Some(tail_left)
    } else if running.is_empty() && full_round.is_empty() {
        None
    } else {
        eta::eta(
            red,
            &running,
            &full_round,
            tail_left,
            tail_full,
            red_round_ms,
        )
        .green_ms
    };
    Some(BatchEstimate {
        green_ms,
        red_round_ms,
        text: text(now, red, green_ms, red_round_ms),
    })
}

/// The typical length of a landed batch of the project over recent batches, in ms.
pub fn batch_length(d: &Daemon, project: &str) -> Option<u64> {
    let lens: Vec<u64> = d
        .store
        .batches(Some(project), HISTORY)
        .unwrap_or_default()
        .iter()
        .filter(|b| b.phase == "landed")
        .filter_map(|b| b.finished_at.map(|f| f.saturating_sub(b.at)))
        .collect();
    eta::batch_len_median(&lens)
}

/// The recent landed batches of the project as samples, newest first: kind, whole length
/// (forming to landed, so re-checks and restarts count) and the re-check part.
pub fn samples_of(d: &Daemon, project: &str) -> Vec<eta::Sample> {
    d.store
        .batches(Some(project), HISTORY)
        .unwrap_or_default()
        .iter()
        .filter(|b| b.phase == "landed")
        .filter_map(|b| {
            let len_ms = b.finished_at?.saturating_sub(b.at);
            let entries =
                crate::landing::step_entries(&d.store.batch_steps(b.id).unwrap_or_default());
            let tasks = b.tasks.split(',').filter(|t| !t.is_empty()).count();
            Some(eta::Sample {
                kind: eta::BatchKind::of_batch(tasks, &entries),
                len_ms,
                recheck_ms: eta::recheck_ms(&entries),
            })
        })
        .collect()
}

/// Develop is taken to be moving when one of the last three landed batches had to re-check
/// after a fold.
const MOVING_LOOKBACK: usize = 3;

/// The forecast length of each planned group of the given kinds (`None` without a landed batch).
pub fn forecasts(
    d: &Daemon,
    project: &str,
    kinds: &[eta::BatchKind],
) -> Vec<Option<eta::Forecast>> {
    let samples = samples_of(d, project);
    let moving = samples
        .iter()
        .take(MOVING_LOOKBACK)
        .any(|s| s.recheck_ms > 0);
    kinds
        .iter()
        .map(|k| eta::forecast(&samples, *k, moving))
        .collect()
}

/// When each planned group lands, as "lands ~HH:MM (<median it comes from>)" (empty when no
/// batch has landed): after the live batches (the latest of their green finishes), each group
/// takes the recent length of batches of its own kind. `running_ms` are the live batches' time
/// left.
pub fn queue_texts(
    d: &Daemon,
    project: &str,
    kinds: &[eta::BatchKind],
    running_ms: &[u64],
    now: u64,
) -> Vec<String> {
    queue_times(d, project, kinds, running_ms, now)
        .map(|times| {
            times
                .into_iter()
                .map(|(at, f)| format!("lands ~{} ({})", clock(at), f.source_text()))
                .collect()
        })
        .unwrap_or_else(|| vec![String::new(); kinds.len()])
}

/// Absolute finishes and their sources in planned group order.
pub(crate) fn queue_times(
    d: &Daemon,
    project: &str,
    kinds: &[eta::BatchKind],
    running_ms: &[u64],
    now: u64,
) -> Option<Vec<(u64, eta::Forecast)>> {
    let fs: Vec<_> = forecasts(d, project, kinds)
        .into_iter()
        .collect::<Option<_>>()?;
    let ahead = running_ms.iter().max().map(|m| now.saturating_add(*m));
    Some(
        eta::queued_lands_each(now, ahead, &fs)
            .into_iter()
            .zip(fs)
            .collect(),
    )
}

/// How far off the recent first estimates were, in words; `None` with no landed batch that
/// had one.
pub fn accuracy_text(d: &Daemon, project: &str) -> Option<String> {
    let rows = d.store.batch_eta_errors(project, 20).ok()?;
    let pairs: Vec<(u64, u64)> = rows.iter().filter(|r| r.3).map(|r| (r.1, r.2)).collect();
    let e = eta::median_error_ms(&pairs)?;
    let how = match e {
        0 => "on time".to_string(),
        e if e > 0 => format!("{} late", eta::span_text(e as u64)),
        e => format!("{} early", eta::span_text(e.unsigned_abs())),
    };
    Some(format!(
        "estimates: batches landed a median of {how} (last {})",
        pairs.len()
    ))
}

/// The ETA fields of one batch for `/landing`.
pub fn json_of(est: Option<&BatchEstimate>) -> serde_json::Value {
    serde_json::json!({
        "eta_green_ms": est.and_then(|e| e.green_ms),
        "eta_red_round_ms": est.and_then(|e| e.red_round_ms),
        "eta_text": est.map(|e| e.text.clone()).unwrap_or_default(),
    })
}
