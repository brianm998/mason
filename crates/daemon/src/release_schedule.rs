// SPDX-License-Identifier: GPL-3.0-or-later

//! `kind = "release"` schedules (task 1699, decision 1847): the automatic private builds of a
//! train, nightly and when its queue drains. The rules are pure (`mason_core::release_auto`);
//! this file gathers their facts (the build records, the quiet timer, git's count of what
//! landed) and starts the build through the same `releases::commands::start` the owner uses,
//! with the trigger `nightly` or `drained`. A build started here is private: nothing in this
//! file publishes.

use crate::config::ProjectCfg;
use crate::daemon::Daemon;
use crate::releases::commands::{landed_since_cached, start, train_name, StartReq};
use crate::schedule::{row_name, ReleaseSpec, Spec};
use mason_core::release_auto::{decide, Facts, Newest, Settings, Source, Verdict};
use mason_core::*;
use mason_store::ScheduleRow;
use std::sync::Arc;

/// How long git's count of what landed is trusted.
const LANDED_TTL_MS: u64 = 10 * 60_000;

fn failed(r: &BuildRecord) -> bool {
    matches!(
        r.outcome,
        Some(
            ReleaseOutcome::FailedBeforeUpload
                | ReleaseOutcome::FailedAfterUpload
                | ReleaseOutcome::Unconfirmed
        )
    ) && r.visibility != ReleaseVisibility::Discarded
}

/// The project's recurring jobs with the release schedules its repository declares (task
/// 2525): a train with a `[train.schedule]` and no registration `kind = "release"` table of its
/// own gets one, named `release-<train>`. A registration table for the train replaces the
/// repository's entirely, `enabled = false` included.
pub fn all_specs(p: &ProjectCfg) -> Vec<Spec> {
    let mut specs = p.schedules();
    let Ok(cfg) = crate::releases::version::config_of(p) else {
        return specs;
    };
    let single = cfg.trains.len() == 1;
    for t in &cfg.trains {
        let Some(sc) = t.schedule else { continue };
        let covered = specs.iter().any(|s| {
            s.release.as_ref().is_some_and(|r| match &r.train {
                Some(n) => n == &t.name,
                None => single,
            })
        });
        if covered {
            continue;
        }
        let d = Settings::default();
        specs.push(Spec {
            name: format!("release-{}", t.name),
            kind: "release".into(),
            every_ms: 24 * 3_600_000,
            title: String::new(),
            body: String::new(),
            command: None,
            parser: "tap".into(),
            results_file: None,
            timeout: std::time::Duration::from_secs(1800),
            ci: None,
            deps: None,
            cmd: None,
            release: Some(ReleaseSpec {
                train: Some(t.name.clone()),
                settings: Settings {
                    enabled: true,
                    source: Source::Repository,
                    every_days: sc.every_days,
                    nightly_at: sc.at,
                    when_drained: sc.when_drained,
                    settle_ms: sc.settle_ms.unwrap_or(d.settle_ms),
                    min_gap_ms: sc.min_gap_ms.unwrap_or(d.min_gap_ms),
                },
            }),
            rolling: None,
            runs_here: false,
        });
    }
    specs
}

/// The facts of one train at `now` (`tz_min`: the local offset). Read from the records in the
/// World, so a restart keeps a failed build's hold. The quiet timer is the only memory.
pub fn facts(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    spec: &Spec,
    row: &ScheduleRow,
    now: u64,
    tz_min: i32,
) -> Result<Facts, String> {
    let rel = spec.release.as_ref().ok_or("not a release schedule")?;
    let pid = d.project_id_by_name(&project.id).ok_or("no such project")?;
    let train = train_name(d, pid, rel.train.as_deref()).map_err(|r| r.reason)?;
    let w = d.world().map_err(|e| e.to_string())?;
    let mut builds: Vec<&BuildRecord> = w
        .releases
        .values()
        .filter(|r| r.project == pid && r.train == train)
        .collect();
    builds.sort_by_key(|r| r.build);
    let newest = builds.last().map(|r| Newest {
        build: r.build,
        created_ms: r.created_at.0,
        failed: failed(r),
        failed_ms: r
            .steps
            .iter()
            .filter_map(|s| s.ended_at.map(|t| t.0))
            .max()
            .unwrap_or(r.created_at.0),
    });
    // What the next build would carry on from: the newest build that is not a cancelled one
    // or a failed one the owner cleared, so clearing it makes its changes new again.
    let reference = builds.iter().rev().find(|r| {
        r.outcome != Some(ReleaseOutcome::Cancelled)
            && !(r.outcome.is_some() && r.visibility == ReleaseVisibility::Discarded)
    });
    let landed = reference
        .and_then(|r| landed_since_cached(d, pid, &train, &r.base_sha, now, LANDED_TTL_MS));
    // In flight: the lowest task of the project that is queued, exploring, developing, testing,
    // in review or landing. Tasks waiting on a person do not count.
    let busy_task = w
        .tasks
        .values()
        .filter(|t| t.project == pid && full_test::busy_state(t.state))
        .map(|t| t.id.0)
        .min();
    let busy = busy_task.is_some();
    let drained_since = {
        let mut q = d.intro.quiet.lock().unwrap_or_else(|e| e.into_inner());
        let t = q.entry(row_name(&project.id, &spec.name)).or_default();
        // Only the timer's start is read; the duration is the rules' business.
        t.look(busy, now, u64::MAX);
        t.since
    };
    Ok(Facts {
        now,
        tz_min,
        last_run: row.last_run,
        drained_since,
        busy_task,
        newest,
        has_ready: builds
            .iter()
            .any(|r| r.outcome == Some(ReleaseOutcome::Ready)),
        building: builds.iter().any(|r| !r.finished()),
        landed,
    })
}

/// One look for the introspect tick: keeps the outlook and, when a build is due, notes its
/// trigger for [`run`] and returns it.
pub fn look_at(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    spec: &Spec,
    row: &ScheduleRow,
    now: u64,
    tz_min: i32,
) -> Option<release_auto::Trigger> {
    let rel = spec.release.as_ref()?;
    let name = row_name(&project.id, &spec.name);
    let line = |s: String| {
        d.intro
            .outlooks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.clone(), s);
    };
    let f = match facts(d, project, spec, row, now, tz_min) {
        Ok(f) => f,
        Err(e) => {
            line(format!("cannot tell: {e}"));
            return None;
        }
    };
    match decide(&rel.settings, &f) {
        Verdict::Build(t) => {
            line(format!("starting a {} build", t.name()));
            crate::introspect::set_trigger(d, &name, t.name());
            Some(t)
        }
        Verdict::Wait(say) => {
            line(say);
            None
        }
    }
}

/// Is a build of the train due now?
pub fn due(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    spec: &Spec,
    row: &ScheduleRow,
    now: u64,
) -> bool {
    look_at(
        d,
        project,
        spec,
        row,
        now,
        crate::ci_schedule::local_offset_min(),
    )
    .is_some()
}

/// The sidebar's line for a release schedule's row, or null.
pub fn outlook_of(d: &Daemon, row: &ScheduleRow) -> serde_json::Value {
    if row.kind != "release" {
        return serde_json::Value::Null;
    }
    d.intro
        .outlooks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&row.name)
        .map_or(serde_json::Value::Null, |s| serde_json::json!(s))
}

/// Start the build the tick found due. A refusal is a sentence, not a failure.
pub fn run(
    d: &Arc<Daemon>,
    project: &ProjectCfg,
    spec: &Spec,
    _row: &mut ScheduleRow,
    _now: u64,
) -> String {
    let Some(rel) = spec.release.as_ref() else {
        return "not a release schedule".into();
    };
    let key = row_name(&project.id, &spec.name);
    let trigger = d
        .intro
        .triggers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
    let Some((trigger, _)) = trigger else {
        return "a release schedule starts a build by its own triggers; use `mason release start` for one now".into();
    };
    let req = StartReq {
        project: project.id.clone(),
        train: rel.train.clone(),
        trigger: Some(trigger.clone()),
        ..Default::default()
    };
    match start(d, &req) {
        Ok(v) => format!(
            "started build {} ({trigger})",
            v["build"].as_u64().unwrap_or(0)
        ),
        Err(r) => format!("not started: {}", r.reason),
    }
}
