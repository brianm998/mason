// SPDX-License-Identifier: GPL-3.0-or-later

//! Each paired node's load over time (task 3826). Every poll of a node is folded into 5-minute
//! buckets; a bucket is saved to `timing_samples` when a poll of a later one arrives, so the
//! 30-day limit and the daily rollups of the timing history apply. The series all start with
//! [`NODE_SERIES_PREFIX`] (the slowdown detector skips them) and their key is the node's id.
//! `mason node load` reads them back by hour. Recording and display only: nothing here changes
//! what a node is given.
//!
//! A poll stands for the time since the one before it, at most [`MAX_GAP_MS`] (so a daemon that
//! was down adds no time). A failed poll is unreachable time and gives no reading; a value the
//! node did not report is left out. The bucket still open when the daemon stops is lost.

use crate::daemon::Daemon;
use crate::nodes::{Fault, View};
use mason_core::introspect::{TimingSample, NODE_SERIES_PREFIX};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

pub const BUCKET_MS: u64 = 5 * 60_000;
/// The most one poll stands for.
pub const MAX_GAP_MS: u64 = 60_000;
const HOUR_MS: u64 = 3_600_000;
/// The longest span served: what the store keeps.
pub const MAX_HOURS: u64 = 30 * 24;

/// This machine, for a node that runs on it: the CPU masond and its agents use is then counted
/// in the node's "other" CPU, and is recorded apart.
#[derive(Clone, Copy, Debug, Default)]
pub struct Here<'a> {
    pub hardware_id: Option<&'a str>,
    /// Percent of the machine.
    pub cpu_pct: Option<u64>,
}

#[derive(Clone, Copy, Default)]
struct Stat {
    n: u64,
    sum: u64,
    peak: u64,
}

impl Stat {
    fn add(&mut self, v: Option<u64>) {
        if let Some(v) = v {
            self.n += 1;
            self.sum += v;
            self.peak = self.peak.max(v);
        }
    }

    /// The mean of the values times `scale`, rounded.
    fn mean(&self, scale: u64) -> Option<u64> {
        (self.n > 0).then(|| (self.sum * scale + self.n / 2) / self.n)
    }

    fn peak(&self) -> Option<u64> {
        (self.n > 0).then_some(self.peak)
    }
}

#[derive(Default)]
struct Bucket {
    start: u64,
    observed_ms: u64,
    unreachable_ms: u64,
    full_ms: u64,
    refused_ms: BTreeMap<&'static str, u64>,
    cpu: Stat,
    other: Stat,
    jobs: Stat,
    coordinator: Stat,
    pressure: Option<u64>,
    swap_mb: Option<u64>,
    disk_gb: Option<u64>,
}

impl Bucket {
    fn rows(&self, nid: &str) -> Vec<(String, TimingSample)> {
        let secs = |ms: u64| (ms + 500) / 1000;
        let mut values: Vec<(String, Option<u64>)> = [
            ("observed_s", Some(secs(self.observed_ms))),
            ("unreachable_s", Some(secs(self.unreachable_ms))),
            ("full_s", Some(secs(self.full_ms))),
            ("cpu_mean", self.cpu.mean(1)),
            ("cpu_peak", self.cpu.peak()),
            ("other_cpu_mean", self.other.mean(1)),
            ("other_cpu_peak", self.other.peak()),
            // Hundredths of a job: the value is a whole number.
            ("jobs_mean_x100", self.jobs.mean(100)),
            ("jobs_peak", self.jobs.peak()),
            ("coord_cpu_mean", self.coordinator.mean(1)),
            ("coord_cpu_peak", self.coordinator.peak()),
            ("mem_pressure_peak", self.pressure),
            ("swap_mb_peak", self.swap_mb),
            ("disk_gb_low", self.disk_gb),
        ]
        .into_iter()
        .map(|(n, v)| (n.to_string(), v))
        .collect();
        values.extend(
            self.refused_ms
                .iter()
                .map(|(why, ms)| (format!("refused_s:{why}"), Some(secs(*ms)))),
        );
        values
            .into_iter()
            .filter_map(|(name, v)| {
                let series = format!("{NODE_SERIES_PREFIX}{name}");
                Some((
                    format!("load:{nid}:{series}:{}", self.start),
                    TimingSample {
                        at: self.start,
                        project: String::new(),
                        series,
                        key: nid.to_string(),
                        value: v?,
                    },
                ))
            })
            .collect()
    }
}

#[derive(Default)]
struct NodeFold {
    last_ms: Option<u64>,
    bucket: Option<Bucket>,
}

/// The open bucket of each node.
#[derive(Default)]
pub struct LoadHistory {
    nodes: BTreeMap<String, NodeFold>,
}

/// The status a poll read, or `None` when it got none (the view then still holds an older one).
fn answered(v: &View) -> Option<&Value> {
    let fresh = v.failures == 0 && matches!(v.fault, None | Some(Fault::Incompatible(_)));
    v.status.as_ref().filter(|_| fresh)
}

/// A node's `why_not` as a reason with no figures in it.
pub fn reason_of(why: &str) -> &'static str {
    if why.starts_with("the owner turned remote work off") {
        "switched off"
    } else if why.starts_with("updating to runtime") {
        "updating"
    } else if why.starts_with("too hot") {
        "heat"
    } else if why.starts_with("CPU ") && why.contains("from other work") {
        "other CPU"
    } else if why.starts_with("memory pressure") {
        "memory pressure"
    } else if why.contains("of swap in use") {
        "swap"
    } else if why.contains("job slots are in use") {
        "job slots full"
    } else if why == "no compile slot is free" {
        "no compile slot"
    } else if why.contains("of disk free") {
        "disk"
    } else {
        "other"
    }
}

impl LoadHistory {
    /// Fold in the poll of node `nid` that left `view` at `at`. The samples of the bucket this
    /// poll ends, if it starts a later one.
    pub fn add(
        &mut self,
        nid: &str,
        at: u64,
        view: &View,
        here: Here<'_>,
    ) -> Vec<(String, TimingSample)> {
        let node = self.nodes.entry(nid.to_string()).or_default();
        let dt = node
            .last_ms
            .map_or(0, |p| at.saturating_sub(p).min(MAX_GAP_MS));
        node.last_ms = Some(at);
        let start = at / BUCKET_MS * BUCKET_MS;
        let mut done = vec![];
        if node.bucket.as_ref().is_some_and(|b| b.start < start) {
            if let Some(b) = node.bucket.take() {
                done = b.rows(nid);
            }
        }
        let b = node.bucket.get_or_insert_with(|| Bucket {
            start,
            ..Bucket::default()
        });
        b.observed_ms += dt;
        let Some(s) = answered(view) else {
            b.unreachable_ms += dt;
            return done;
        };
        let jobs = s["jobs"]["running"].as_u64();
        b.cpu.add(s["cpu_pct"].as_u64());
        b.other.add(s["other_cpu_pct"].as_u64());
        b.jobs.add(jobs);
        if let (Some(n), Some(max)) = (jobs, s["jobs"]["max"].as_u64()) {
            if max > 0 && n >= max {
                b.full_ms += dt;
            }
        }
        if s["accepting"].as_bool() == Some(false) {
            let why = reason_of(s["why_not"].as_str().unwrap_or_default());
            *b.refused_ms.entry(why).or_default() += dt;
        }
        let max = |a: Option<u64>, v: Option<u64>| a.into_iter().chain(v).max();
        b.pressure = max(b.pressure, s["memory"]["pressure"].as_u64());
        b.swap_mb = max(b.swap_mb, s["memory"]["swap_used_mb"].as_u64());
        b.disk_gb = b
            .disk_gb
            .into_iter()
            .chain(s["disk_free_gb"].as_u64())
            .min();
        // Only a node on this very machine shares its CPU with the coordinator.
        let same = here.hardware_id.is_some() && s["hardware_id"].as_str() == here.hardware_id;
        if same {
            b.coordinator.add(here.cpu_pct);
        }
        done
    }
}

/// The percent of the machine masond and its agents use, from a reading no older than a minute.
pub fn coordinator_cpu_pct(u: &mason_protocol::CpuUsage, now: u64) -> Option<u64> {
    if u.busy_permille < 0 || now.saturating_sub(u.sampled_ms) > 60_000 {
        return None;
    }
    let permille: u64 = u
        .shares
        .iter()
        .filter(|s| matches!(s.kind.as_str(), "masond" | "task" | "batch" | "sccache"))
        .map(|s| u64::from(s.permille))
        .sum();
    Some((permille + 5) / 10)
}

/// After a poll: fold it in and save the bucket it ended.
pub(crate) fn record(d: &Arc<Daemon>, nid: &str, v: &View) {
    let here = Here {
        hardware_id: crate::node_serve::hardware_id(),
        cpu_pct: coordinator_cpu_pct(&d.cpu_reading().usage, crate::daemon::now_ms()),
    };
    let rows = d.nodes.load_add(nid, v.polled_ms, v, here);
    if !rows.is_empty() {
        if let Err(e) = d.store.add_timing_samples(&rows) {
            tracing::warn!("cannot save the load of node {nid}: {e}");
        }
    }
}

#[derive(Default)]
struct Sum {
    observed: u64,
    unreachable: u64,
    full: u64,
    refused: BTreeMap<String, u64>,
    /// Name to `(sum of value * weight, weight)`.
    means: BTreeMap<String, (u64, u64)>,
    peaks: BTreeMap<String, u64>,
    disk_low: Option<u64>,
}

impl Sum {
    /// Add one bucket: its samples by name (without the prefix).
    fn add(&mut self, bucket: &BTreeMap<&str, u64>) {
        let get = |n: &str| bucket.get(n).copied().unwrap_or(0);
        self.observed += get("observed_s");
        self.unreachable += get("unreachable_s");
        self.full += get("full_s");
        // A mean counts for as long as the node answered in its bucket.
        let weight = get("observed_s")
            .saturating_sub(get("unreachable_s"))
            .max(1);
        for (name, v) in bucket {
            if let Some(why) = name.strip_prefix("refused_s:") {
                *self.refused.entry(why.to_string()).or_default() += v;
            } else if name.contains("_mean") {
                let m = self.means.entry(name.to_string()).or_default();
                m.0 += v * weight;
                m.1 += weight;
            } else if name.contains("_peak") {
                let p = self.peaks.entry(name.to_string()).or_default();
                *p = (*p).max(*v);
            } else if *name == "disk_gb_low" {
                self.disk_low = Some(self.disk_low.map_or(*v, |d| d.min(*v)));
            }
        }
    }

    fn mean(&self, name: &str) -> Option<f64> {
        self.means.get(name).map(|(s, w)| *s as f64 / *w as f64)
    }

    fn json(&self) -> Value {
        json!({
            "observed_s": self.observed, "unreachable_s": self.unreachable, "full_s": self.full,
            "refused_s": self.refused,
            "cpu_mean": self.mean("cpu_mean"), "cpu_peak": self.peaks.get("cpu_peak"),
            "other_cpu_mean": self.mean("other_cpu_mean"),
            "other_cpu_peak": self.peaks.get("other_cpu_peak"),
            "jobs_mean": self.mean("jobs_mean_x100").map(|v| v / 100.0),
            "jobs_peak": self.peaks.get("jobs_peak"),
            "coord_cpu_mean": self.mean("coord_cpu_mean"),
            "coord_cpu_peak": self.peaks.get("coord_cpu_peak"),
            "mem_pressure_peak": self.peaks.get("mem_pressure_peak"),
            "swap_mb_peak": self.peaks.get("swap_mb_peak"),
            "disk_gb_low": self.disk_low,
        })
    }
}

/// The last `hours` clock hours of node `nid` up to `now`, one entry each (an hour with nothing
/// recorded has `observed_s` 0), and the summary of them all.
pub fn report(samples: &[TimingSample], nid: &str, now: u64, hours: u64) -> Value {
    let hours = hours.clamp(1, MAX_HOURS);
    let first = (now / HOUR_MS).saturating_sub(hours - 1);
    let mut buckets: BTreeMap<u64, BTreeMap<&str, u64>> = BTreeMap::new();
    for s in samples.iter().filter(|s| s.key == nid) {
        if let Some(name) = s.series.strip_prefix(NODE_SERIES_PREFIX) {
            if s.at >= first * HOUR_MS && s.at <= now {
                buckets.entry(s.at).or_default().insert(name, s.value);
            }
        }
    }
    let mut total = Sum::default();
    let mut by_hour: BTreeMap<u64, Sum> = BTreeMap::new();
    for (at, b) in &buckets {
        total.add(b);
        by_hour.entry(at / HOUR_MS).or_default().add(b);
    }
    let out: Vec<Value> = (first..=now / HOUR_MS)
        .map(|h| {
            let mut v = by_hour
                .get(&h)
                .map_or_else(|| Sum::default().json(), Sum::json);
            v["at"] = json!(h * HOUR_MS);
            v
        })
        .collect();
    let share = |s: u64| (total.observed > 0).then(|| s as f64 / total.observed as f64);
    let top = total.refused.iter().max_by_key(|r| *r.1).map(|r| r.0);
    json!({
        "hours": out,
        "summary": {
            "observed_s": total.observed,
            "full_share": share(total.full),
            "refused_share": share(total.refused.values().sum()),
            "top_reason": top,
            "unreachable_share": share(total.unreachable),
            "swap_mb_peak": total.peaks.get("swap_mb_peak"),
        },
    })
}

type Res = Result<axum::Json<Value>, (axum::http::StatusCode, axum::Json<Value>)>;

/// `GET /nodes/load?name=&hours=`: every paired node's history, or the named one's.
pub async fn load(
    axum::extract::State(d): axum::extract::State<Arc<Daemon>>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Res {
    let fail =
        |code: axum::http::StatusCode, msg: String| (code, axum::Json(json!({"error": msg})));
    let internal = axum::http::StatusCode::INTERNAL_SERVER_ERROR;
    let mut rows = d
        .store
        .list_nodes()
        .map_err(|e| fail(internal, e.to_string()))?;
    if let Some(name) = q.get("name") {
        rows.retain(|r| &r.name == name);
        if rows.is_empty() {
            return Err(fail(
                axum::http::StatusCode::NOT_FOUND,
                format!("no paired node is called {name:?}"),
            ));
        }
    }
    let hours = q
        .get("hours")
        .and_then(|h| h.parse().ok())
        .unwrap_or(24)
        .clamp(1, MAX_HOURS);
    let now = crate::daemon::now_ms();
    let samples = d
        .store
        .timing_samples_between(now.saturating_sub(hours * HOUR_MS), now)
        .map_err(|e| fail(internal, e.to_string()))?;
    let cfg = d.nodes.cfg(&d.cfg.config_dir);
    let nodes: Vec<Value> = rows
        .iter()
        .map(|r| {
            let mut v = report(&samples, &r.nid, now, hours);
            v["name"] = json!(r.name);
            v["nid"] = json!(r.nid);
            v["first_runs"] = json!(crate::placement_audit::first_runs_of(
                &d,
                None,
                Some(&r.nid),
                cfg.red_window
            ));
            // What the node last said it runs under, else what it is sent.
            v["max_jobs"] = d
                .nodes
                .view(&r.nid)
                .and_then(|x| x.status)
                .map(|s| s["jobs"]["max"].clone())
                .filter(|m| !m.is_null())
                .unwrap_or_else(|| json!(cfg.settings_for(&r.name).max_jobs));
            for h in v["hours"].as_array_mut().into_iter().flatten() {
                let at = h["at"].as_u64().unwrap_or(0);
                h["time"] = json!(mason_core::local_time::day_hm(
                    at,
                    crate::localtime::offset_min_at(at)
                ));
            }
            v
        })
        .collect();
    Ok(axum::Json(json!({ "nodes": nodes })))
}
