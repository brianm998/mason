// SPDX-License-Identifier: GPL-3.0-or-later

//! `GET /releases/downloads`: per-release and per-asset download totals, a "before tracking
//! began" figure, and day, week or month buckets by platform (release-downloads series D3,
//! decision 1786). The arithmetic is `mason_releases::downloads`; this reads D1's snapshot
//! rows and the base commit's release.toml (none is fine) and writes the JSON.

use super::version::{config_of, Error};
use super::Missing;
use crate::Daemon;
use mason_releases::downloads::{date_of, report, Classified, Grain, Opts, Report, Snap};
use mason_releases::{classify_tag, Config, ReleaseClass};
use serde_json::{json, Value};
use std::collections::HashMap;

/// What the route was asked.
#[derive(Default)]
pub struct Query {
    pub train: Option<String>,
    pub by: Option<String>,
    pub release: Option<String>,
    pub other: bool,
    pub since: u64,
}

fn class_json(c: &ReleaseClass) -> (&'static str, Value, Value, Value) {
    match c {
        ReleaseClass::Train {
            train,
            version,
            build,
            ..
        } => ("train", json!(train), json!(version), json!(build)),
        ReleaseClass::Versioned { version } => {
            ("versioned", Value::Null, json!(version), Value::Null)
        }
        ReleaseClass::Other => ("other", Value::Null, Value::Null, Value::Null),
    }
}

fn platform_name(i: usize) -> &'static str {
    ["macos", "windows", "linux", "other"][i]
}

/// The JSON of a finished report. Pure, so a test can read it.
pub fn report_json(project: &str, as_of: Option<u64>, by: Grain, r: &Report) -> Value {
    let releases: Vec<Value> = r
        .releases
        .iter()
        .map(|x| {
            let (class, train, version, build) = class_json(&x.class);
            let legacy = matches!(x.class, ReleaseClass::Train { legacy: true, .. });
            json!({
                "id": x.release_id, "repo": x.repo, "tag": x.tag, "class": class,
                "train": train, "version": version, "build": build, "legacy": legacy,
                "published": x.published, "total": x.total,
                "before_tracking": x.before_tracking, "since_tracking": x.since_tracking,
                "corrections": x.corrections, "last_7d": x.last_7d, "last_30d": x.last_30d,
                "lowered": x.lowered,
                "assets": x.assets.iter().map(|a| json!({
                    "id": a.asset_id, "name": a.name, "platform": platform_name(
                        mason_releases::downloads::platform_index(a.platform)),
                    "total": a.total, "before_tracking": a.before_tracking,
                    "since_tracking": a.since_tracking, "corrections": a.corrections,
                    "lowered": a.lowered,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let buckets: Vec<Value> = r
        .buckets
        .iter()
        .map(|b| {
            json!({"start": b.start, "macos": b.by_platform[0], "windows": b.by_platform[1],
                   "linux": b.by_platform[2], "other": b.by_platform[3], "total": b.total()})
        })
        .collect();
    let mut platforms = serde_json::Map::new();
    for (i, n) in r.platforms.iter().enumerate() {
        platforms.insert(platform_name(i).into(), json!(n));
    }
    json!({
        "project": project, "as_of": as_of, "by": by.name(),
        "tracking_since": r.tracking_since.map(date_of),
        "releases": releases, "buckets": buckets, "platforms": platforms,
        "before_tracking": r.before_tracking, "notes": r.notes,
    })
}

fn classifier(cfg: Option<&Config>) -> impl Fn(&str) -> Classified + '_ {
    move |tag| {
        let class = classify_tag(cfg, tag);
        let overrides = match (&class, cfg) {
            (ReleaseClass::Train { train, .. }, Some(c)) => c
                .train(train)
                .map(|t| t.assets.platforms.clone())
                .unwrap_or_default(),
            _ => vec![],
        };
        Classified { class, overrides }
    }
}

/// `GET /releases/downloads` for `project`.
pub fn downloads_json(d: &Daemon, project: &str, q: &Query) -> Result<Value, Error> {
    let by = match q.by.as_deref() {
        None => Grain::Day,
        Some(s) => Grain::parse(s)
            .ok_or_else(|| Error::Cannot(format!("--by is day, week or month, not {s:?}")))?,
    };
    let w = d.world().map_err(|e| Error::Cannot(e.to_string()))?;
    let pid = w
        .projects
        .values()
        .find(|p| p.name == project)
        .map(|p| p.id)
        .ok_or_else(|| Missing::Project(project.to_string()))?;
    let cfg = d.project(pid).and_then(|p| config_of(p).ok());
    if let Some(t) = &q.train {
        if !cfg.as_ref().is_some_and(|c| c.train(t).is_some()) {
            return Err(Missing::Train(t.clone()).into());
        }
    }
    let rows = d
        .store
        .download_snapshots(project, 0)
        .map_err(|e| Error::Cannot(e.to_string()))?;
    let mut starts: HashMap<String, u64> = HashMap::new();
    let mut as_of: Option<u64> = None;
    let mut snaps = Vec::with_capacity(rows.len());
    for r in rows {
        let e = starts.entry(r.repo.clone()).or_insert(r.seen_at);
        *e = (*e).min(r.seen_at);
        snaps.push(Snap {
            repo: r.repo,
            release_id: r.release_id,
            tag: r.tag,
            published_at: r.published_at,
            asset_id: r.asset_id,
            asset_name: r.asset_name,
            count: r.count,
            seen_at: r.seen_at,
        });
    }
    for repo in starts.keys() {
        if let Some(p) = d
            .store
            .downloads_polled(repo)
            .map_err(|e| Error::Cannot(e.to_string()))?
        {
            as_of = Some(as_of.map_or(p, |a| a.max(p)));
        }
    }
    let cl = classifier(cfg.as_ref());
    let mut rep = report(
        &snaps,
        &starts,
        &cl,
        &Opts {
            grain: by,
            other: q.other,
            train: q.train.as_deref(),
            release: q.release.as_deref(),
            since: q.since,
            as_of: as_of.unwrap_or(0),
        },
    );
    Ok(report_json(project, as_of, by, &rep))
}
