// SPDX-License-Identifier: GPL-3.0-or-later

//! `GET /releases/downloads`: per-release and per-asset download totals, a "before tracking
//! began" figure, and day, week or month buckets by platform (release-downloads series D3,
//! decision 1786). The arithmetic is `mason_releases::downloads`; this reads D1's snapshot
//! rows and the base commit's release.toml (none is fine) and writes the JSON.

use super::version::{config_of, Error};
use super::Missing;
use crate::Daemon;
use mason_protocol as pb;
use mason_releases::downloads::{
    daily_30, daily_30_since, date_of, hidden_other, period_totals, platform_index, report,
    Classified, Grain, Opts, Report, Snap,
};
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

pub fn platform_name(i: usize) -> &'static str {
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
                "lowered": x.lowered, "suspect": x.suspect,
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
        "tracking_since": r.tracking_since.map(local_date),
        "releases": releases, "buckets": buckets, "platforms": platforms,
        "before_tracking": r.before_tracking, "suspect": r.suspect, "notes": r.notes,
    })
}

/// The local offset the day buckets use: the one at the last poll, so "today" is the owner's
/// today. (Days either side of a DST change keep that offset; they shift by an hour at most.)
fn tz_of(as_of: Option<u64>) -> i32 {
    crate::localtime::offset_min_at(as_of.unwrap_or_else(crate::daemon::now_ms))
}

/// `YYYY-MM-DD` of `ms` in the local zone at that instant.
fn local_date(ms: u64) -> String {
    date_of(ms, crate::localtime::offset_min_at(ms))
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

/// A finished report with what it was built from.
pub struct Loaded {
    pub by: Grain,
    pub as_of: Option<u64>,
    pub report: Report,
    /// Releases of the project that are no train's or version's.
    pub hidden_other: u32,
}

/// Read the snapshot rows of `project` and build the report for `q`. The route, the DOWNLOADS
/// view and the accounting refresh all come through here, so they cannot disagree.
pub fn load_report(d: &Daemon, project: &str, q: &Query) -> Result<Loaded, Error> {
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
        if cfg.as_ref().is_none_or(|c| c.train(t).is_none()) {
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
    let report = report(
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
            tz_min: tz_of(as_of),
        },
    );
    Ok(Loaded {
        by,
        as_of,
        report,
        hidden_other: hidden_other(&snaps, &cl),
    })
}

/// `GET /releases/downloads` for `project`.
pub fn downloads_json(d: &Daemon, project: &str, q: &Query) -> Result<Value, Error> {
    let l = load_report(d, project, q)?;
    Ok(report_json(project, l.as_of, l.by, &l.report))
}

fn pb_asset(a: &mason_releases::downloads::AssetRow) -> pb::DownloadAsset {
    pb::DownloadAsset {
        id: a.asset_id,
        name: a.name.clone(),
        platform: platform_name(platform_index(a.platform)).into(),
        total: a.total,
        before_tracking: a.before_tracking,
        since_tracking: a.since_tracking,
        corrections: a.corrections,
        lowered: a.lowered,
    }
}

/// Does the project name a GitHub repo to read downloads from?
pub fn has_repo(d: &Daemon, project: &str) -> bool {
    crate::release_downloads::release_repos(d)
        .iter()
        .any(|t| t.projects.iter().any(|p| p == project))
}

/// The DOWNLOADS view of `project`: the report, as the monitors draw it.
pub fn downloads_view(d: &Daemon, project: &str, by: &str, other: bool) -> pb::Downloads {
    let by = if by.is_empty() { "day" } else { by };
    let q = Query {
        by: Some(by.to_string()),
        other,
        ..Default::default()
    };
    let has = has_repo(d, project);
    let Ok(l) = load_report(d, project, &q) else {
        return pb::Downloads {
            project: project.into(),
            by: by.into(),
            other,
            has_repo: has,
            ..Default::default()
        };
    };
    let r = &l.report;
    pb::Downloads {
        project: project.into(),
        by: l.by.name().into(),
        as_of_ms: l.as_of.unwrap_or(0),
        tracking_since: r.tracking_since.map(local_date).unwrap_or_default(),
        releases: r
            .releases
            .iter()
            .map(|x| {
                let (class, train, version, build) = class_json(&x.class);
                pb::DownloadRelease {
                    id: x.release_id,
                    repo: x.repo.clone(),
                    tag: x.tag.clone(),
                    class: class.into(),
                    train: train.as_str().unwrap_or("").into(),
                    version: version.as_str().unwrap_or("").into(),
                    build: build.as_u64().unwrap_or(0),
                    legacy: matches!(x.class, ReleaseClass::Train { legacy: true, .. }),
                    published: x.published.clone(),
                    total: x.total,
                    before_tracking: x.before_tracking,
                    since_tracking: x.since_tracking,
                    corrections: x.corrections,
                    last_7d: x.last_7d,
                    last_30d: x.last_30d,
                    lowered: x.lowered,
                    suspect: x.suspect,
                    assets: x.assets.iter().map(pb_asset).collect(),
                }
            })
            .collect(),
        buckets: r
            .buckets
            .iter()
            .map(|b| pb::DownloadBucket {
                start: b.start.clone(),
                macos: b.by_platform[0],
                windows: b.by_platform[1],
                linux: b.by_platform[2],
                other: b.by_platform[3],
                total: b.total(),
            })
            .collect(),
        platforms: Some(pb::DownloadPlatforms {
            macos: r.platforms[0],
            windows: r.platforms[1],
            linux: r.platforms[2],
            other: r.platforms[3],
        }),
        before_tracking: r.before_tracking,
        hidden_other: if other { 0 } else { l.hidden_other },
        notes: r.notes.clone(),
        other,
        has_repo: has,
    }
}

/// What the Releases card and the Release page need, worked out on the refresh thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Numbers {
    /// Every release of the project together (the not-set-up Releases page's line).
    pub project: TrainNumbers,
    /// Per train.
    pub trains: std::collections::BTreeMap<String, TrainNumbers>,
    /// Per release tag.
    pub tags: std::collections::BTreeMap<String, TagNumbers>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrainNumbers {
    pub total: u64,
    pub last_7d: u64,
    pub last_30d: u64,
    pub suspect: u64,
    pub daily_30: Vec<u32>,
    pub as_of: u64,
    pub tracking_since: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagNumbers {
    pub total: u64,
    pub day: u64,
    pub week: u64,
    pub month: u64,
    pub assets: Vec<mason_releases::downloads::AssetRow>,
    pub as_of: u64,
    pub tracking_since: u64,
}

/// The per-train and per-tag numbers of `project`, or `None` when it has no GitHub repo.
/// Reads the store: call it from the refresh thread, never while a view is built.
pub fn numbers(d: &Daemon, project: &str) -> Option<Numbers> {
    if !has_repo(d, project) {
        return None;
    }
    let all = Query {
        other: true,
        ..Default::default()
    };
    let l = load_report(d, project, &all).ok()?;
    let as_of = l.as_of.unwrap_or(0);
    let tracking = l.report.tracking_since.unwrap_or(0);
    let tz = tz_of(l.as_of);
    let since = daily_30_since(as_of, tz);
    // The project line counts what the Downloads page lists by default: CI data and prebuilt
    // libraries ("other") are left out.
    let mut out = Numbers::default();
    let mine = Query {
        since,
        ..Default::default()
    };
    if let Ok(one) = load_report(d, project, &mine) {
        out.project = TrainNumbers {
            total: one.report.releases.iter().map(|r| r.total).sum(),
            last_7d: one.report.releases.iter().map(|r| r.last_7d).sum(),
            last_30d: one.report.releases.iter().map(|r| r.last_30d).sum(),
            suspect: one.report.suspect,
            daily_30: daily_30(&one.report.buckets, as_of, tz),
            as_of,
            tracking_since: tracking,
        };
    }
    // Per tag: the day buckets of that release alone.
    for rel in &l.report.releases {
        let q = Query {
            release: Some(rel.tag.clone()),
            ..Default::default()
        };
        let Ok(one) = load_report(d, project, &q) else {
            continue;
        };
        let (day, week, month) = period_totals(&one.report.buckets, as_of, tz);
        out.tags.insert(
            rel.tag.clone(),
            TagNumbers {
                total: rel.total,
                day,
                week,
                month,
                assets: rel.assets.clone(),
                as_of,
                tracking_since: tracking,
            },
        );
    }
    let trains: Vec<String> = l
        .report
        .releases
        .iter()
        .filter_map(|r| match &r.class {
            ReleaseClass::Train { train, .. } => Some(train.clone()),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    for t in trains {
        let q = Query {
            train: Some(t.clone()),
            since,
            ..Default::default()
        };
        let Ok(one) = load_report(d, project, &q) else {
            continue;
        };
        out.trains.insert(
            t,
            TrainNumbers {
                total: one.report.releases.iter().map(|r| r.total).sum(),
                last_7d: one.report.releases.iter().map(|r| r.last_7d).sum(),
                last_30d: one.report.releases.iter().map(|r| r.last_30d).sum(),
                suspect: one.report.suspect,
                daily_30: daily_30(&one.report.buckets, as_of, tz),
                as_of,
                tracking_since: tracking,
            },
        );
    }
    Some(out)
}
