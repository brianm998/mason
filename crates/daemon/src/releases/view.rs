// SPDX-License-Identifier: GPL-3.0-or-later

//! The Releases and Release views (#1690). Both read the accounting snapshot and the world's
//! build records and nothing else: no git run and no network call happens while a view is
//! built (the version plan is worked out on the refresh thread, see `accounting`). The one
//! file read is the bounded tail of a build's log. The rules that decide anything are
//! `mason_releases::view` and `mason_releases::history`.

use super::accounting::{ProjectSnap, Snap};
use super::downloads::{Numbers, TagNumbers, TrainNumbers};
use super::lost::Warning;
use mason_core::*;
use mason_engine::World;
use mason_protocol as pb;
use mason_releases::view as rules;

/// The most log lines a view carries, and the most bytes read to find them.
const LOG_LINES: usize = 40;
const LOG_BYTES: u64 = 16 * 1024;

fn open(r: &BuildRecord) -> bool {
    !r.finished() && r.cancel_reason.is_empty()
}

fn rref(r: &BuildRecord) -> pb::ReleaseRef {
    pb::ReleaseRef {
        version: r.version.clone(),
        build: r.build,
        tag: r.tag.clone(),
        at_ms: r.created_at.0,
        id: r.id.0,
    }
}

fn failed(r: &BuildRecord) -> bool {
    matches!(
        r.outcome,
        Some(ReleaseOutcome::FailedBeforeUpload | ReleaseOutcome::FailedAfterUpload)
    )
}

fn train_view(
    name: &str,
    snap: Option<&Snap>,
    records: &[&BuildRecord],
    problem: &str,
    downloads: Option<&Numbers>,
) -> pb::TrainReleases {
    let by = |v: ReleaseVisibility| records.iter().filter(move |r| r.visibility == v);
    // Only a ready build is offered for publishing: a failed or unfinished one has a draft too.
    let drafts: Vec<&&BuildRecord> = by(ReleaseVisibility::Draft)
        .filter(|r| r.outcome == Some(ReleaseOutcome::Ready))
        .collect();
    let newest_draft = drafts.iter().max_by_key(|r| r.build);
    let plan = snap.and_then(|s| s.plan.as_ref());
    let last_public = plan
        .and_then(|p| p.last_public.as_ref())
        .map(|e| {
            let rec = records.iter().find(|r| r.tag == e.tag);
            pb::ReleaseRef {
                version: e.version.clone(),
                build: e.build.unwrap_or(0),
                tag: e.tag.clone(),
                at_ms: rec.map_or(0, |r| r.created_at.0),
                id: rec.map_or(0, |r| r.id.0),
            }
        })
        .or_else(|| {
            by(ReleaseVisibility::Public)
                .max_by_key(|r| r.build)
                .map(|r| rref(r))
        });
    let next = plan.map(|p| {
        let default_version = p.default_version.clone().unwrap_or_default();
        let check = match p.default_version.as_deref().map(|v| p.check(v)) {
            Some(Ok(_)) => pb::VersionCheck {
                ok: true,
                ..Default::default()
            },
            Some(Err(r)) => pb::VersionCheck {
                ok: false,
                rule: r.rule.name().into(),
                message: r.message,
            },
            None => pb::VersionCheck {
                ok: false,
                rule: String::new(),
                message: "no version can be proposed".into(),
            },
        };
        pb::NextBuild {
            default_version,
            build: p.next_build,
            check: Some(check),
        }
    });
    let counts = snap.map(|s| {
        let a = &s.account;
        let n = |l: &mason_releases::accounting::Landed| (l.tasks.len() + l.untasked.len()) as u32;
        pb::ReleaseCounts {
            since_public: n(&a.since_public),
            since_build: n(&a.since_build),
            in_flight: a.in_flight.len() as u32,
            waiting: a.waiting.len() as u32,
        }
    });
    let any_open = records.iter().any(|r| open(r));
    let latest = records.iter().max_by_key(|r| r.id);
    let phase = if any_open {
        "running"
    } else if latest.is_some_and(|r| failed(r)) {
        "failed"
    } else {
        "idle"
    };
    let (enabled, reason) =
        rules::release_now(true, (!problem.is_empty()).then_some(problem), any_open);
    pb::TrainReleases {
        name: name.into(),
        setup: pb::SetupState::SetupConfigured as i32,
        last_public,
        drafts: Some(pb::DraftsSummary {
            count: drafts.len() as u32,
            newest_version: newest_draft.map_or_else(String::new, |r| r.version.clone()),
            newest_build: newest_draft.map_or(0, |r| r.build),
        }),
        superseded: by(ReleaseVisibility::Superseded).count() as u32,
        next,
        counts,
        phase: phase.into(),
        outlook: String::new(),
        triggers: vec![],
        plan: Some(pb::PlanProgress::default()),
        release_now: Some(pb::ReleaseNow { enabled, reason }),
        problem: problem.into(),
        downloads: downloads.map(|n| summary(n.trains.get(name))),
        failure: None,
    }
}

/// The card's failure line: the build the train's alert is about, in the alert's words, and what
/// its recorded destination and job steps say shipped.
fn failure_view(w: &World, r: &BuildRecord) -> pb::ReleaseFailure {
    use super::runner::{DEST_STEP, JOB_STEP, NOT_KNOWN};
    let (mut uploaded, mut not_uploaded, mut not_known) = (vec![], vec![], vec![]);
    for s in &r.steps {
        let (name, dest) = match (
            s.name.strip_prefix(DEST_STEP),
            s.name.strip_prefix(JOB_STEP),
        ) {
            (Some(n), _) => (n.to_string(), true),
            (_, Some(n)) => (n.to_string(), false),
            _ => continue,
        };
        match s.state {
            ReleaseStepState::Done if dest => uploaded.push(name),
            ReleaseStepState::Failed if s.reason != NOT_KNOWN => not_uploaded.push(name),
            ReleaseStepState::Failed | ReleaseStepState::Started => not_known.push(name),
            _ => {}
        }
    }
    pb::ReleaseFailure {
        build: Some(rref(r)),
        outcome: r.outcome.map_or("", |o| o.name()).into(),
        line: super::alerts::line(w, r),
        reason: super::alerts::reason_of(r),
        ended_ms: r
            .steps
            .iter()
            .filter_map(|s| s.ended_at)
            .map(|t| t.0)
            .max()
            .unwrap_or(0),
        uploaded,
        not_uploaded,
        not_known,
    }
}

/// Put the watchdog's warnings (task 3759) on the trains of `v`, and of its per-project
/// entries. A train with no failure shows the warning where a failure goes, in the warning
/// colour; one with a failure says it under `problem`. A train whose only open builds are lost
/// is not said to be running.
pub fn add_warnings(v: &mut pb::ReleasesView, w: &World, warnings: &[Warning]) {
    for p in &mut v.projects {
        add_warnings(p, w, warnings);
    }
    let Some(project) = w.projects.values().find(|p| p.name == v.project) else {
        return;
    };
    let pid = project.id;
    for t in &mut v.trains {
        let mine = warnings
            .iter()
            .filter(|x| x.project == pid && x.train == t.name);
        let Some(x) = mine.clone().max_by_key(|x| x.id) else {
            continue;
        };
        let Some(r) = w.releases.get(&x.id) else {
            continue;
        };
        let running = w.releases.values().any(|r| {
            r.project == pid
                && r.train == t.name
                && open(r)
                && !mine.clone().any(|x| x.lost && x.id == r.id)
        });
        if !running && t.phase == "running" {
            t.phase = "idle".into();
        }
        if t.failure.is_none() {
            t.outlook = x.line.clone();
            t.failure = Some(pb::ReleaseFailure {
                build: Some(rref(r)),
                outcome: ReleaseOutcome::Unconfirmed.name().into(),
                line: x.line.clone(),
                reason: x.detail.clone(),
                ..Default::default()
            });
        } else if t.problem.is_empty() {
            t.problem = x.line.clone();
        } else {
            t.problem = format!("{}; {}", t.problem, x.line);
        }
    }
}

/// The card's downloads; a train with no snapshot rows has zeros, not an unset summary.
fn summary(t: Option<&TrainNumbers>) -> pb::DownloadsSummary {
    let mut daily = vec![0u32; 30];
    let Some(t) = t else {
        return pb::DownloadsSummary {
            daily_30: daily,
            ..Default::default()
        };
    };
    if t.daily_30.len() == 30 {
        daily = t.daily_30.clone();
    }
    pb::DownloadsSummary {
        total: t.total,
        last_7d: t.last_7d,
        last_30d: t.last_30d,
        suspect: t.suspect,
        daily_30: daily,
        as_of_ms: t.as_of,
        tracking_since_ms: t.tracking_since,
    }
}

fn build_downloads(n: &Numbers, tag: &str) -> pb::BuildDownloads {
    let t = n.tags.get(tag).cloned().unwrap_or_else(TagNumbers::default);
    let mut assets: Vec<_> = t.assets.iter().collect();
    assets.sort_by(|a, b| a.name.cmp(&b.name));
    pb::BuildDownloads {
        total: t.total,
        day_total: t.day,
        week_total: t.week,
        month_total: t.month,
        assets: assets
            .into_iter()
            .map(|a| pb::DownloadAsset {
                id: a.asset_id,
                name: a.name.clone(),
                platform: super::downloads::platform_name(
                    mason_releases::downloads::platform_index(a.platform),
                )
                .into(),
                total: a.total,
                before_tracking: a.before_tracking,
                since_tracking: a.since_tracking,
                corrections: a.corrections,
                lowered: a.lowered,
            })
            .collect(),
        as_of_ms: t.as_of,
        tracking_since_ms: t.tracking_since,
    }
}

/// The Releases view of `project` (a name).
pub fn releases_view(w: &World, project: &str, snap: Option<ProjectSnap>) -> pb::ReleasesView {
    let pid = w
        .projects
        .values()
        .find(|p| p.name == project)
        .map(|p| p.id);
    // A train with an open failure says so on its card, in the alert's words.
    let outlook = |t: &mut pb::TrainReleases| {
        let open = pid.and_then(|p| super::alerts::open_failure(w, p, &t.name));
        if let Some(r) = open {
            t.outlook = super::alerts::line(w, r);
            t.failure = Some(failure_view(w, r));
        }
    };
    let downloads = snap.as_ref().and_then(|s| s.downloads.clone());
    // No snapshot yet: the state is not read, which is not the same as "no release.toml".
    let Some(snap) = snap else {
        return pb::ReleasesView {
            project: project.into(),
            setup: pb::SetupState::SetupUnspecified as i32,
            problem: "release state not read yet".into(),
            ..Default::default()
        };
    };
    let Some(snap) = Some(snap).filter(|s| !s.trains.is_empty() || s.error.is_some()) else {
        return pb::ReleasesView {
            project: project.into(),
            setup: pb::SetupState::SetupNone as i32,
            downloads: project_downloads(downloads.as_ref()),
            ..Default::default()
        };
    };
    let problem = snap.error.clone().unwrap_or_default();
    let trains = snap
        .trains
        .iter()
        .map(|(name, s)| {
            let records: Vec<&BuildRecord> = w
                .releases
                .values()
                .filter(|r| Some(r.project) == pid && &r.train == name)
                .collect();
            let mut t = train_view(name, Some(s), &records, &problem, snap.downloads.as_ref());
            outlook(&mut t);
            t
        })
        .collect();
    pb::ReleasesView {
        project: project.into(),
        setup: pb::SetupState::SetupConfigured as i32,
        trains,
        problem,
        downloads: None,
        projects: vec![],
        night: None,
    }
}

/// The Releases view of one project as a client shows it: configured, `SETTING_UP` when `open`
/// names the steps of an open setup chat for a project with no trains, or `NONE`.
pub fn project_releases(
    w: &World,
    project: &str,
    snap: Option<ProjectSnap>,
    open: impl FnOnce() -> Option<Vec<(&'static str, String)>>,
) -> pb::ReleasesView {
    let v = releases_view(w, project, snap);
    if !v.trains.is_empty()
        || (v.setup != pb::SetupState::SetupNone as i32
            && v.setup != pb::SetupState::SetupUnspecified as i32)
    {
        return v;
    }
    match open() {
        Some(items) => {
            let mut sv = setting_up_view(project, &items);
            sv.downloads = v.downloads.clone();
            sv
        }
        None => v,
    }
}

/// The Releases view of every project in `names` (decision 2381): the entries of
/// `ReleasesView.projects`, in the order given. `snap` and `open` are asked per project name.
pub fn all_projects_releases(
    w: &World,
    names: &[String],
    snap: impl Fn(&str) -> Option<ProjectSnap>,
    open: impl Fn(&str) -> Option<Vec<(&'static str, String)>>,
) -> pb::ReleasesView {
    pb::ReleasesView {
        projects: names
            .iter()
            .map(|n| project_releases(w, n, snap(n), || open(n)))
            .collect(),
        ..Default::default()
    }
}

/// The project-wide downloads line for a project with no trains; unset without a GitHub repo.
fn project_downloads(n: Option<&Numbers>) -> Option<pb::DownloadsSummary> {
    n.map(|n| summary(Some(&n.project)))
}

/// One line for the card: each step of a release setup and where it stands.
pub fn setup_line(items: &[(&str, String)]) -> String {
    items
        .iter()
        .map(|(n, st)| {
            let mark = match st.as_str() {
                "done" => "done",
                "doing" => "doing",
                _ => "pending",
            };
            format!("{n}: {mark}")
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The Releases view of a project whose release setup is under way (task 1692): setup
/// `SETTING_UP` with one stand-in train whose `plan` counts the finished steps and whose
/// `outlook` names each step and its state. The Open chat button needs nothing more.
pub fn setting_up_view(project: &str, items: &[(&str, String)]) -> pb::ReleasesView {
    let done = items.iter().filter(|(_, s)| s == "done").count() as u32;
    pb::ReleasesView {
        project: project.into(),
        setup: pb::SetupState::SetupSettingUp as i32,
        trains: vec![pb::TrainReleases {
            name: project.into(),
            setup: pb::SetupState::SetupSettingUp as i32,
            outlook: setup_line(items),
            plan: Some(pb::PlanProgress {
                done,
                total: items.len() as u32,
                label: "setup".into(),
            }),
            ..Default::default()
        }],
        problem: String::new(),
        downloads: None,
        projects: vec![],
        night: None,
    }
}

/// The last lines of the log at `path`, from a bounded read at its end.
fn log_tail(path: &str) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    if path.is_empty() {
        return vec![];
    }
    let Ok(mut f) = std::fs::File::open(path) else {
        return vec![];
    };
    let len = f.metadata().map_or(0, |m| m.len());
    let start = len.saturating_sub(LOG_BYTES);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return vec![];
    }
    let mut buf = Vec::new();
    if f.take(LOG_BYTES).read_to_end(&mut buf).is_err() {
        return vec![];
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<&str> = text.lines().collect();
    // A read that starts mid-file begins in the middle of a line.
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    let skip = lines.len().saturating_sub(LOG_LINES);
    lines[skip..].iter().map(|l| l.to_string()).collect()
}

/// The Release view of build `id` with no download numbers.
pub fn release_view(w: &World, id: u64, now: u64) -> pb::ReleaseView {
    release_view_with(w, id, now, None)
}

/// The Release view of build `id`. `found` is false when no build has the id. `downloads` is
/// the project's snapshot numbers, when it has a GitHub repo.
pub fn release_view_with(
    w: &World,
    id: u64,
    now: u64,
    downloads: Option<&Numbers>,
) -> pb::ReleaseView {
    let Some(r) = w.releases.get(&ReleaseId(id)) else {
        return pb::ReleaseView {
            id,
            ..Default::default()
        };
    };
    let project = w.projects.get(&r.project).map_or("", |p| p.name.as_str());
    let steps = r
        .steps
        .iter()
        .map(|s| pb::ReleaseStepView {
            name: s.name.clone(),
            state: s.state.name().into(),
            started_ms: s.started_at.0,
            elapsed_ms: s
                .ended_at
                .map_or(now, |e| e.0)
                .saturating_sub(s.started_at.0),
            typical_ms: 0,
            reason: super::runner::step_reason(r, s),
        })
        .collect();
    let siblings: Vec<&BuildRecord> = w
        .releases
        .values()
        .filter(|x| x.project == r.project && x.train == r.train)
        .collect();
    let history = rules::group_history(
        &siblings
            .iter()
            .map(|x| rules::Row {
                id: x.id.0,
                version: x.version.clone(),
                build: x.build,
                public: x.visibility == ReleaseVisibility::Public,
            })
            .collect::<Vec<_>>(),
    )
    .into_iter()
    .map(|g| pb::ReleaseHistoryRow {
        builds: g
            .builds
            .iter()
            .filter_map(|b| siblings.iter().find(|x| x.id.0 == b.id).map(|x| rref(x)))
            .collect(),
        public_build: g.public_build.unwrap_or(0),
        version: g.version,
    })
    .collect();
    let outcome = r.outcome.map_or("", |o| o.name());
    pb::ReleaseView {
        project: project.into(),
        train: r.train.clone(),
        id,
        version: r.version.clone(),
        build: r.build,
        tag: r.tag.clone(),
        visibility: r.visibility.name().into(),
        outcome: outcome.into(),
        steps,
        runs: r
            .runs
            .iter()
            .map(|x| pb::ReleaseRunView {
                step: x.step.clone(),
                provider: x.provider.clone(),
                run_id: x.run_id.clone(),
                url: x.url.clone(),
            })
            .collect(),
        artifacts: r
            .artifacts
            .iter()
            .map(|x| pb::ReleaseArtifactView {
                name: x.name.clone(),
                location: x.location.clone(),
            })
            .collect(),
        log_tail: log_tail(&r.log_path),
        errors: Some(pb::ReleaseErrors {
            messages: r.errors.clone(),
            next_action: rules::next_action(outcome).into(),
        }),
        notes: r.notes.clone(),
        notes_edited: r.notes_edited,
        draft_url: String::new(),
        landed: r.landed,
        incoming: r.incoming,
        base_sha: r.base_sha.clone(),
        history,
        created_ms: r.created_at.0,
        found: true,
        downloads: downloads.map(|n| build_downloads(n, &r.tag)),
    }
}
