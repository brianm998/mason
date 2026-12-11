// SPDX-License-Identifier: GPL-3.0-or-later

//! Rebuild the facts bundle of a past slowdown from the event log and the `takeovers` table
//! (task 2271), for `mason prompts eval capture`.
//!
//! The timing tables are pruned after a month and did not exist for the older windows, so the
//! series are read again from the events the way `timings::LogReader` reads them every day, and
//! cut off at the end of the window: nothing recorded after it is in the bundle. What the log
//! cannot give (the CPU and disk histories, the tasks that were open then) is left out and said
//! so in the bundle's notes. A window the log cannot rebuild enough of is an error, never filled
//! in.

use crate::diagslow::{self, CauseFact, DayFigure, SlowFacts};
use crate::timings::LogReader;
use mason_core::introspect::*;
use mason_store::Store;
use std::collections::BTreeMap;
use std::path::PathBuf;

const DAY_MS: u64 = 24 * HOUR_MS;
/// Values before the start the baseline needs, and after it the shift needs.
pub const MIN_BEFORE: usize = 20;
pub const MIN_AFTER: usize = 5;

/// The window to rebuild.
#[derive(Clone, Debug, Default)]
pub struct Params {
    pub project: String,
    pub series: String,
    /// A key, or `*` for the whole series.
    pub key: String,
    /// The hour (ms) the series moved; 0 to look for it between `detect_from` and `end`
    /// ([`detect_start`]).
    pub start: u64,
    /// Where the search for the start begins.
    pub detect_from: u64,
    /// The end of the window: the facts hold nothing recorded after it.
    pub end: u64,
    /// MASON's own project name (its landed tasks are candidate causes).
    pub self_name: Option<String>,
    /// MASON's own project id, for the diffstat of a landed task.
    pub self_id: Option<String>,
    /// MASON's repository, for the commits of a takeover.
    pub repo: Option<PathBuf>,
}

/// The hour in `[from, end]` where the series stepped up most: the ratio of the mean of the
/// values in the day from that hour (up to `end`) over the mean of the three days before it,
/// with at least [`MIN_BEFORE`] values before and [`MIN_AFTER`] after, and at least 25% up.
/// A mean is used because a median does not move until half the values have: a split in the
/// middle of the step would score as well as the step itself.
pub fn detect_start(pts: &[(u64, u64)], from: u64, end: u64) -> Option<u64> {
    let mean = |v: &[u64]| v.iter().sum::<u64>() as f64 / v.len() as f64;
    let mut best: Option<(f64, u64)> = None;
    let mut h = from / HOUR_MS * HOUR_MS;
    while h <= end {
        let before: Vec<u64> = pts
            .iter()
            .filter(|(a, _)| *a < h && *a + 3 * DAY_MS >= h)
            .map(|(_, v)| *v)
            .collect();
        let after: Vec<u64> = pts
            .iter()
            .filter(|(a, _)| *a >= h && *a <= end && *a < h + DAY_MS)
            .map(|(_, v)| *v)
            .collect();
        if before.len() >= MIN_BEFORE && after.len() >= MIN_AFTER {
            let b = mean(&before);
            if b > 0.0 {
                let ratio = mean(&after) / b;
                if ratio >= 1.25 && best.is_none_or(|(r, _)| ratio > r + 1e-9) {
                    best = Some((ratio, h));
                }
            }
        }
        h += HOUR_MS;
    }
    best.map(|(_, h)| h)
}

/// Read the window's facts out of the store file at `path`, on a copy of it: opening the live
/// store would run its migrations and take its locks.
pub fn from_store_file(path: &std::path::Path, p: &Params) -> Result<SlowFacts, String> {
    let tmp = std::env::temp_dir().join(format!("mpe-capture-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let copy = tmp.join("store.db");
    let r = (|| {
        std::fs::copy(path, &copy).map_err(|e| format!("{}: {e}", path.display()))?;
        for ext in ["-wal", "-shm"] {
            let from = PathBuf::from(format!("{}{ext}", path.display()));
            if from.exists() {
                let _ = std::fs::copy(&from, tmp.join(format!("store.db{ext}")));
            }
        }
        let store = Store::open(&copy).map_err(|e| e.to_string())?;
        build(&store, p)
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    r
}

/// Read the window's facts out of `store`.
pub fn build(store: &Store, p: &Params) -> Result<SlowFacts, String> {
    if p.end <= p.start {
        return Err("the window ends before the series moved".into());
    }
    let anchor = if p.start == 0 { p.detect_from } else { p.start };
    let from = anchor.saturating_sub((BASELINE_DAYS + 1) * DAY_MS);
    let mut r = LogReader::new(from, p.self_name.clone());
    let mut after = 0u64;
    'read: loop {
        let batch = store
            .read_since(after, 5000)
            .map_err(|e| format!("the event log could not be read: {e}"))?;
        if batch.is_empty() {
            break;
        }
        for se in batch {
            after = se.seq;
            if se.event.at.0 > p.end {
                break 'read;
            }
            r.feed(&se.event);
        }
    }
    let log = r.finish();
    let project_series = |s: &&TimingSample| s.project == p.project && s.series == p.series;
    let all: Vec<TimingSample> = log
        .samples
        .into_iter()
        .map(|(_, s)| s)
        .filter(|s| s.at <= p.end)
        .collect();
    let in_series: Vec<TimingSample> = all.iter().filter(project_series).cloned().collect();
    let own = |s: &&TimingSample| p.key == "*" || s.key == p.key;
    let pts: Vec<(u64, u64)> = in_series
        .iter()
        .filter(own)
        .map(|s| (s.at, s.value))
        .collect();
    let mut p = p.clone();
    if p.start == 0 {
        p.start = detect_start(&pts, p.detect_from, p.end).ok_or_else(|| {
            format!(
                "no step up of {}:{} ({}) is visible in the event log between {} and {}",
                p.series,
                p.key,
                p.project,
                utc_minute(p.detect_from),
                utc_minute(p.end)
            )
        })?;
    }
    let p = &p;
    let (before, after_n) = (
        pts.iter().filter(|(a, _)| *a < p.start).count(),
        pts.iter().filter(|(a, _)| *a >= p.start).count(),
    );
    if before < MIN_BEFORE || after_n < MIN_AFTER {
        return Err(format!(
            "the event log rebuilds only {before} values before and {after_n} after the start of {}:{} ({}): too few to judge",
            p.series, p.key, p.project
        ));
    }
    let mut out = SlowFacts {
        project: p.project.clone(),
        series: p.series.clone(),
        key: p.key.clone(),
        unit: series_unit(&p.series).to_string(),
        title: format!("{} {} got slower", p.series, p.key),
        start: p.start,
        ..Default::default()
    };
    out.hourly = diagslow::hourly(
        &pts,
        p.start.saturating_sub(24 * HOUR_MS),
        p.end.saturating_add(HOUR_MS),
    );
    out.keys = diagslow::breakdown(
        &in_series
            .iter()
            .map(|s| (s.key.clone(), s.at, s.value))
            .collect::<Vec<_>>(),
        p.start,
    );
    let mut days: BTreeMap<u64, DayFigure> = BTreeMap::new();
    for r in rollups(&in_series) {
        if !(p.key == "*" || r.key == p.key) {
            continue;
        }
        let e = days.entry(r.day).or_insert(DayFigure {
            day: r.day,
            n: 0,
            median: 0,
            p90: 0,
        });
        if r.n > e.n {
            e.median = r.median;
        }
        e.n += r.n;
        e.p90 = e.p90.max(r.p90);
    }
    out.daily = days.into_values().collect();
    if p.key == "*" {
        out.notes.push(
            "the series is the whole mix: a day's median is that of its busiest key and its p90 the highest of the keys".into(),
        );
    }
    // The changes: the log's own, the takeovers, and what the store noted.
    let cfrom = p.start.saturating_sub(CAUSE_BEFORE_MS);
    let inside = |at: u64| at >= cfrom && at <= p.end;
    let mut changes = log.changes;
    for t in store.takeovers(1000).unwrap_or_default() {
        if inside(t.at_ms) {
            changes.push(Change {
                at: t.at_ms,
                kind: "takeover".into(),
                what: format!(
                    "masond {} to {} ({}, takeovers row {})",
                    t.from_sha.chars().take(9).collect::<String>(),
                    t.to_sha.chars().take(9).collect::<String>(),
                    t.kind,
                    t.id
                ),
            });
        }
    }
    changes.extend(store.changes_between(cfrom, p.end).unwrap_or_default());
    changes.retain(|c| inside(c.at));
    for c in candidates(&changes, p.start) {
        let mut detail = String::new();
        if let Some(path) = &p.repo {
            if c.kind == "takeover" {
                if let Some((a, b)) = diagslow::takeover_range(&c.what) {
                    detail = mason_landing::git::run(
                        path,
                        &[
                            "log",
                            "--first-parent",
                            "-n",
                            "15",
                            "--format=%h %s",
                            &format!("{a}..{b}"),
                        ],
                    )
                    .map(|l| format!("commits {a}..{b}:\n{}", l.trim()))
                    .unwrap_or_default();
                }
            } else if c.kind == "landed" {
                if let (Some(n), Some(id)) = (diagslow::landed_task(&c.what), &p.self_id) {
                    detail = diagslow::diffstat_of(path, id, n);
                }
            }
        }
        out.causes.push(CauseFact {
            at: c.at,
            kind: c.kind,
            what: c.what,
            detail: detail.chars().take(1500).collect(),
        });
    }
    out.notes.push(
        "rebuilt afterwards from the event log: the CPU and disk histories and the list of open tasks were not recorded and are empty".into(),
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_is_the_hour_the_series_steps_up() {
        // 30 values a week back at 100, then from hour 40 of day 10 on at 300.
        let day10 = 10 * DAY_MS;
        let mut pts: Vec<(u64, u64)> = (0..30)
            .map(|i| (day10 - 3 * DAY_MS + i * HOUR_MS, 100))
            .collect();
        pts.extend((0..8).map(|i| (day10 + i * HOUR_MS, 100)));
        pts.extend((0..10).map(|i| (day10 + 8 * HOUR_MS + i * 600_000, 300)));
        let got = detect_start(&pts, day10, day10 + 14 * HOUR_MS);
        assert_eq!(got, Some(day10 + 8 * HOUR_MS));
        // A flat series has no start.
        let flat: Vec<(u64, u64)> = (0..40)
            .map(|i| (day10 - 3 * DAY_MS + i * HOUR_MS, 100))
            .collect();
        assert_eq!(detect_start(&flat, day10 - 2 * DAY_MS, day10), None);
        // Too few values after the step: none found.
        assert_eq!(detect_start(&pts[..31], day10, day10 + 14 * HOUR_MS), None);
    }

    #[test]
    fn an_empty_log_rebuilds_nothing_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("s.db")).unwrap();
        let e = build(
            &store,
            &Params {
                project: "p".into(),
                series: "step".into(),
                key: "test".into(),
                start: 10 * DAY_MS,
                end: 10 * DAY_MS + 5 * HOUR_MS,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(e.contains("too few to judge"), "{e}");
        let e = build(
            &store,
            &Params {
                start: 5,
                end: 5,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(e.contains("ends before"));
    }
}
