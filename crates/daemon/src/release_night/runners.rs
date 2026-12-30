// SPDX-License-Identifier: GPL-3.0-or-later

//! What a build of a train takes of GitHub's runners, and how many are free (task 4295,
//! decision 4201). The counts of the last builds of each train are kept in the store's `meta`
//! table; the free runners come from the broker.

use crate::daemon::Daemon;
use crate::releases::commands;
use mason_adapter_api::release_provider::RanJob;
use mason_core::release_night::{Runners, ALL, MACOS};
use mason_core::BuildRecord;
use mason_engine::World;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const KEY: &str = "release_night_runners";
const LINUX: &str = "linux";
/// Builds of a train whose counts are kept.
const BUILDS_KEPT: usize = 5;
/// Build numbers remembered as looked at, so that none is asked about twice.
const LOOKED_KEPT: usize = 20;
/// Counts of the account's jobs older than this say nothing.
const COUNTS_GOOD_MS: u64 = 10 * 60_000;
/// How long a build just started may not show in the account's counts.
const SHOWS_AFTER_MS: u64 = 5 * 60_000;

/// What one build took of one platform.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Took {
    jobs: u32,
    /// The most that ran at the same time.
    peak: u32,
}

/// By platform, over the jobs of all the runs of a build together.
fn took(jobs: &[RanJob]) -> BTreeMap<&'static str, Took> {
    // Ends sort before starts at the same moment: one job after another is one runner.
    let mut edges: BTreeMap<&'static str, Vec<(u64, i32)>> = BTreeMap::new();
    for j in jobs {
        let mac = j.labels.iter().any(|l| crate::remote::is_macos(l));
        let e = edges.entry(if mac { MACOS } else { LINUX }).or_default();
        e.push((j.started_ms, 1));
        e.push((j.ended_ms.max(j.started_ms.saturating_add(1)), -1));
    }
    edges
        .into_iter()
        .map(|(platform, mut e)| {
            e.sort_unstable();
            let (mut now, mut t) = (0i32, Took::default());
            for (_, step) in e {
                now += step;
                t.jobs += u32::from(step > 0);
                t.peak = t.peak.max(now.max(0) as u32);
            }
            (platform, t)
        })
        .collect()
}

fn load(d: &Daemon) -> Value {
    d.store
        .meta(KEY)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}))
}

fn list(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

/// Mark build `build` of a train as looked at and keep what its jobs took, if any ran.
pub fn keep(d: &Daemon, project: &str, train: &str, build: u64, jobs: &[RanJob]) {
    let mut all = load(d);
    let t = &mut all[format!("{project}/{train}")];
    let mut looked = list(&t["looked"]);
    looked.push(json!(build));
    let drop = looked.len().saturating_sub(LOOKED_KEPT);
    looked.drain(..drop);
    let mut builds = list(&t["builds"]);
    if !jobs.is_empty() {
        let platforms: serde_json::Map<String, Value> = took(jobs)
            .into_iter()
            .map(|(p, t)| (p.to_string(), json!({"jobs": t.jobs, "peak": t.peak})))
            .collect();
        builds.retain(|b| b["build"] != build);
        builds.push(json!({"build": build, "platforms": platforms}));
        builds.sort_by_key(|b| b["build"].as_u64());
        let drop = builds.len().saturating_sub(BUILDS_KEPT);
        builds.drain(..drop);
    }
    *t = json!({"looked": looked, "builds": builds});
    let text = all.to_string();
    if let Err(e) = d.store.edit_meta(KEY, move |_| Some(text)) {
        tracing::warn!("cannot keep the release builds' runner counts: {e}");
    }
}

/// Keep the counts of the builds that ended since the last look. Each is looked at once, and
/// the provider answers from what it read while it followed the build.
pub(super) fn learn(d: &std::sync::Arc<Daemon>, w: &World) {
    let kept = load(d);
    let mut trains: BTreeMap<(String, &str), Vec<&BuildRecord>> = BTreeMap::new();
    for r in w.releases.values() {
        if let Some(p) = d.project(r.project) {
            trains
                .entry((p.id.clone(), r.train.as_str()))
                .or_default()
                .push(r);
        }
    }
    for ((project, train), mut builds) in trains {
        builds.sort_by_key(|r| std::cmp::Reverse(r.build));
        let looked = list(&kept[format!("{project}/{train}")]["looked"]);
        for r in builds.into_iter().take(BUILDS_KEPT).rev() {
            if !r.finished() || looked.iter().any(|n| n.as_u64() == Some(r.build)) {
                continue;
            }
            let run = r.runs.iter().rev().find(|x| x.step == "build");
            let jobs = run.and_then(|x| {
                let provider = commands::provider_of(d, r)?;
                let run = mason_adapter_api::release_provider::RunRef(x.run_id.clone());
                provider.ran_jobs(&run).ok().flatten()
            });
            keep(d, &project, train, r.build, &jobs.unwrap_or_default());
        }
    }
}

/// The runners a build of the train takes: per platform, the median of the most at once in
/// its kept builds (the higher of the two middle ones). `None` with none kept.
pub(super) fn needs(d: &Daemon, project: &str, train: &str) -> Option<Runners> {
    let builds = list(&load(d)[format!("{project}/{train}")]["builds"]);
    if builds.is_empty() {
        return None;
    }
    let median = |p: &str| {
        let mut peaks: Vec<u32> = builds
            .iter()
            .map(|b| b["platforms"][p]["peak"].as_u64().unwrap_or(0) as u32)
            .collect();
        peaks.sort_unstable();
        peaks[peaks.len() / 2]
    };
    Some(
        [MACOS, LINUX]
            .into_iter()
            .map(|p| (p.to_string(), median(p)))
            .collect(),
    )
}

#[derive(Default)]
pub(super) struct Free {
    pub(super) free: Runners,
    pub(super) limits: Runners,
    pub(super) unknown: Option<String>,
}

/// The macOS runners the full run of schedule row `row` was started with, at most `units`:
/// the broker keeps only its whole cap, so this is what the schedule's settings send.
fn full_macos(d: &Daemon, row: &str, units: u32, ceiling: u32) -> u32 {
    let half = (ceiling / 2).max(1);
    for (_, project) in d.projects() {
        for spec in crate::release_schedule::all_specs(project) {
            if crate::schedule::row_name(&project.id, &spec.name) != row {
                continue;
            }
            let Some(ci) = spec.ci.as_ref() else {
                continue;
            };
            let input = |name: &str| ci.inputs.iter().find(|(k, _)| k == name).map(|(_, v)| v);
            let left_out = d
                .store
                .full_tests(&project.id, &spec.name)
                .unwrap_or_default()
                .iter()
                .max_by_key(|t| t.started_ms)
                .is_some_and(|t| t.note.starts_with("macOS legs left out"));
            if left_out || input("macos").is_some_and(|v| v == "false") {
                return 0;
            }
            let asked = input("max_macos_runners")
                .and_then(|v| v.parse().ok())
                .or(ci.max_macos_runners)
                .unwrap_or(half);
            return asked.min(units);
        }
    }
    half.min(units)
}

/// The free runners of the account at `now`.
pub(super) fn free(d: &Daemon, w: &World, now: u64) -> Free {
    let (used, limit, _) = d.broker.gha_use_for_full();
    let (mac_used, mac_limit, mac_ceiling, _) = d.broker.gha_macos_use();
    let gha = d.broker.snapshot()["gha"].take();
    let number = |v: &Value| v.as_u64().unwrap_or(0) as u32;
    let ceiling = number(&gha["ceiling"]);
    let read_at = gha["read_at_ms"].as_u64().unwrap_or(0);
    let unreadable = list(&gha["not_counted"]);
    let unknown = if let Some(repo) = unreadable.first().and_then(Value::as_str) {
        Some(format!("cannot read the jobs of {repo}"))
    } else if read_at == 0 {
        Some("the account's jobs were never read".into())
    } else if now.saturating_sub(read_at) > COUNTS_GOOD_MS {
        Some("the account's jobs were last read over 10 minutes ago".into())
    } else if ceiling == 0 || mac_ceiling == 0 {
        Some("the account's runner limit is 0".into())
    } else {
        None
    };
    if unknown.is_some() {
        return Free {
            unknown,
            ..Default::default()
        };
    }

    // The builds that run now: what their jobs are of the "other" ones, and what a build just
    // started has yet to show.
    let (mut releases, mut unseen) = ((0u32, 0u32), (0u32, 0u32));
    for r in w.releases.values().filter(|r| !r.finished()) {
        let Some(n) = d.project(r.project).and_then(|p| needs(d, &p.id, &r.train)) else {
            continue;
        };
        let mac = n.get(MACOS).copied().unwrap_or(0);
        let all: u32 = n.values().sum();
        if now.saturating_sub(r.created_at.0) < SHOWS_AFTER_MS {
            unseen = (unseen.0 + mac, unseen.1 + all);
        } else {
            releases = (releases.0 + mac, releases.1 + all);
        }
    }
    let (mut full_mac, mut full_all) = (0u32, 0u32);
    for f in list(&gha["full_runs"]) {
        let units = number(&f["units_at_most"]);
        let row = f["schedule"].as_str().unwrap_or_default();
        full_mac += full_macos(d, row, units, mac_ceiling);
        full_all += units;
    }

    // The broker's `used` also holds the part of a limit above the account's ceiling, and
    // stops at the limit.
    let jobs = |used: u32, limit: u32, ceiling: u32, other: u32| {
        let above = limit
            .saturating_sub(ceiling)
            .min(limit.saturating_sub(other.min(limit)));
        used.saturating_sub(above) + other.saturating_sub(limit)
    };
    // A full run counts at its cap: what of it the other jobs do not already show.
    let free_of = |ceiling: u32, jobs: u32, full: u32, other: u32, rel: u32, unseen: u32| {
        let rest = full.saturating_sub(other.saturating_sub(rel));
        ceiling.saturating_sub(jobs + rest + unseen)
    };
    let other_mac = number(&gha["macos"]["other"]);
    let other = number(&gha["other"]);
    let mac = free_of(
        mac_ceiling,
        jobs(mac_used, mac_limit, mac_ceiling, other_mac),
        full_mac,
        other_mac,
        releases.0,
        unseen.0,
    );
    let all = free_of(
        ceiling,
        jobs(used, limit, ceiling, other),
        full_all,
        other,
        releases.1,
        unseen.1,
    );
    let by = |mac, all| Runners::from([(MACOS.to_string(), mac), (ALL.to_string(), all)]);
    Free {
        free: by(mac, all),
        limits: by(mac_ceiling, ceiling),
        unknown: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(label: &str, started_ms: u64, ended_ms: u64) -> RanJob {
        RanJob {
            labels: vec![label.into()],
            started_ms,
            ended_ms,
        }
    }

    #[test]
    fn the_peak_is_over_all_the_runs_of_a_build_together() {
        // Two workflows' runs that overlap, one macOS job after another, and a Linux one.
        let jobs = [
            job("macos-15", 10, 50),
            job("xcode-27", 20, 30),
            job("macos-15", 30, 60),
            job("ubuntu-latest", 0, 100),
        ];
        let t = took(&jobs);
        assert_eq!(t[MACOS], Took { jobs: 3, peak: 2 });
        assert_eq!(t[LINUX], Took { jobs: 1, peak: 1 });
    }
}
