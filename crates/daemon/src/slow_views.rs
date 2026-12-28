// SPDX-License-Identifier: GPL-3.0-or-later

//! Views that took long to reach a monitor (s4251, decision 4002).
//!
//! Every view handed to a socket is timed from the subscription or event that asked for it, in
//! three parts: the wait before its build began, the wait for a store connection, and the rest
//! of the build. Views over two seconds are logged and kept; the times of all views give the
//! median, the 95th percentile and the slowest per view kind over the last hour. All in memory.

use mason_store::Hold;
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// A view that took longer than this is slow.
const SLOW: Duration = Duration::from_secs(2);
/// How many slow views are kept.
const KEPT: usize = 50;
/// How many of them the printed lines and the Health page show.
const SHOWN: usize = 10;
/// The most timings kept per view kind for the hour's figures.
const PER_KIND: usize = 5_000;
const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;
/// The page on screen is slow when the 95th percentile of its last ten minutes is over this...
const PAGE_SLOW_MS: u64 = 5_000;
/// ...and has been for this long.
const PAGE_SLOW_FOR_MS: u64 = 10 * MINUTE_MS;

/// What asked for a view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Snapshot,
    ProjectChange,
    NewPage,
    Event,
}

impl Why {
    pub fn name(self) -> &'static str {
        match self {
            Why::Snapshot => "snapshot",
            Why::ProjectChange => "project change",
            Why::NewPage => "new page",
            Why::Event => "event",
        }
    }
}

/// One view as it was handed to a socket.
#[derive(Clone, Debug)]
pub struct Sample {
    pub kind: String,
    /// Empty: all projects.
    pub project: String,
    pub why: Why,
    /// The view is the page on screen, not the sidebar or header around it.
    pub page: bool,
    pub queue: Duration,
    pub store: Duration,
    pub build: Duration,
    /// The store call that held a connection longest at that time.
    pub holder: Option<Hold>,
}

impl Sample {
    pub fn total(&self) -> Duration {
        self.queue + self.store + self.build
    }
}

#[derive(Clone)]
struct Slow {
    at_ms: u64,
    sample: Sample,
}

#[derive(Default)]
struct Kind {
    /// `(at_ms, total_ms, page)`, oldest first.
    times: VecDeque<(u64, u64, bool)>,
    logged_at: Option<u64>,
    left_out: u64,
    /// Since when the page's 95th percentile has been too high.
    page_slow_since: Option<u64>,
}

impl Kind {
    fn judge_page(&mut self, now_ms: u64) -> Option<u64> {
        let from = now_ms.saturating_sub(10 * MINUTE_MS);
        let mut page: Vec<u64> = self
            .times
            .iter()
            .filter(|(at, _, page)| *page && *at > from)
            .map(|(_, total, _)| *total)
            .collect();
        page.sort_unstable();
        let p95 = percentile(&page, 95).filter(|p| *p > PAGE_SLOW_MS);
        match p95 {
            Some(_) => self.page_slow_since = self.page_slow_since.or(Some(now_ms)),
            None => self.page_slow_since = None,
        }
        p95
    }
}

/// Nearest rank, of a sorted list.
fn percentile(sorted: &[u64], p: usize) -> Option<u64> {
    let rank = (sorted.len() * p).div_ceil(100);
    sorted.get(rank.checked_sub(1)?).copied()
}

fn secs(d: Duration) -> String {
    format!("{:.1} s", d.as_secs_f64())
}

fn name_project(p: &str) -> &str {
    if p.is_empty() {
        "all projects"
    } else {
        p
    }
}

fn line(s: &Sample) -> String {
    let mut l = format!(
        "{} ({}, {}): {}: queue {}, store {}, build {}",
        s.kind,
        name_project(&s.project),
        s.why.name(),
        secs(s.total()),
        secs(s.queue),
        secs(s.store),
        secs(s.build),
    );
    if let Some(h) = &s.holder {
        l.push_str(&format!(
            "; longest read {} on {} ({})",
            h.call,
            h.thread,
            secs(h.held)
        ));
    }
    l
}

#[derive(Default)]
struct Inner {
    slow: VecDeque<Slow>,
    kinds: BTreeMap<String, Kind>,
    /// [`SLOW`] unless a test changed it.
    threshold: Option<Duration>,
}

#[derive(Default)]
pub struct SlowViews(Mutex<Inner>);

impl SlowViews {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Change what counts as slow (tests).
    #[doc(hidden)]
    pub fn set_threshold(&self, t: Duration) {
        self.lock().threshold = Some(t);
    }

    pub fn is_slow(&self, total: Duration) -> bool {
        total > self.lock().threshold.unwrap_or(SLOW)
    }

    /// Note one view. A slow one is kept, and logged at most once a minute per view kind; the
    /// line that was logged is returned.
    pub fn record(&self, now_ms: u64, sample: Sample) -> Option<String> {
        let mut g = self.lock();
        let slow = sample.total() > g.threshold.unwrap_or(SLOW);
        let k = g.kinds.entry(sample.kind.clone()).or_default();
        let from = now_ms.saturating_sub(HOUR_MS);
        while k.times.len() >= PER_KIND || k.times.front().is_some_and(|t| t.0 <= from) {
            k.times.pop_front();
        }
        k.times
            .push_back((now_ms, sample.total().as_millis() as u64, sample.page));
        k.judge_page(now_ms);
        if !slow {
            return None;
        }
        let mut logged = None;
        if k.logged_at
            .is_none_or(|at| now_ms.saturating_sub(at) >= MINUTE_MS)
        {
            let mut l = format!("slow view {}", line(&sample));
            if k.left_out > 0 {
                l.push_str(&format!(" ({} more of this kind left out)", k.left_out));
            }
            tracing::warn!("{l}");
            k.logged_at = Some(now_ms);
            k.left_out = 0;
            logged = Some(l);
        } else {
            k.left_out += 1;
        }
        if g.slow.len() >= KEPT {
            g.slow.pop_front();
        }
        g.slow.push_back(Slow {
            at_ms: now_ms,
            sample,
        });
        logged
    }

    /// The view kinds whose page has been too slow for ten minutes, with the 95th percentile.
    pub fn slow_pages(&self, now_ms: u64) -> Vec<(String, u64)> {
        let mut g = self.lock();
        let mut out = vec![];
        for (name, k) in g.kinds.iter_mut() {
            let Some(p95) = k.judge_page(now_ms) else {
                continue;
            };
            if k.page_slow_since
                .is_some_and(|since| now_ms.saturating_sub(since) >= PAGE_SLOW_FOR_MS)
            {
                out.push((name.clone(), p95));
            }
        }
        out
    }

    /// `slow_views` in `GET /health`: the last slow views (newest first), the hour's figures per
    /// view kind, and `lines`, what a client shows. No lines while there are no slow views.
    pub fn json(&self, now_ms: u64) -> Value {
        let g = self.lock();
        let from = now_ms.saturating_sub(HOUR_MS);
        let mut lines = vec![];
        let mut kinds = vec![];
        for (name, k) in &g.kinds {
            let mut times: Vec<u64> = k.times.iter().filter(|t| t.0 > from).map(|t| t.1).collect();
            times.sort_unstable();
            let (Some(median), Some(p95), Some(max)) = (
                percentile(&times, 50),
                percentile(&times, 95),
                times.last().copied(),
            ) else {
                continue;
            };
            let l = format!(
                "{name}, last hour: median {}, 95th percentile {}, slowest {} ({} built)",
                secs(Duration::from_millis(median)),
                secs(Duration::from_millis(p95)),
                secs(Duration::from_millis(max)),
                times.len(),
            );
            if g.slow.iter().any(|s| &s.sample.kind == name) {
                lines.push(l.clone());
            }
            kinds.push(json!({
                "kind": name, "count": times.len(), "median_ms": median, "p95_ms": p95,
                "max_ms": max, "line": l,
            }));
        }
        let recent: Vec<Value> = g
            .slow
            .iter()
            .rev()
            .map(|s| {
                let x = &s.sample;
                json!({
                    "at_ms": s.at_ms, "kind": x.kind, "project": x.project, "why": x.why.name(),
                    "total_ms": x.total().as_millis() as u64,
                    "queue_ms": x.queue.as_millis() as u64,
                    "store_ms": x.store.as_millis() as u64,
                    "build_ms": x.build.as_millis() as u64,
                    "holder": x.holder.as_ref().map(|h| json!({
                        "call": h.call, "thread": h.thread, "held_ms": h.held.as_millis() as u64,
                    })),
                    "line": line(x),
                })
            })
            .collect();
        lines.extend(g.slow.iter().rev().take(SHOWN).map(|s| line(&s.sample)));
        json!({"recent": recent, "kinds": kinds, "lines": lines})
    }
}
