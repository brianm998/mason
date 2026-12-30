// SPDX-License-Identifier: GPL-3.0-or-later

//! `kind = "release"` schedules (task 1699, decision 1847): the automatic private builds of a
//! train, nightly and when its queue drains. The rules are pure (`mason_core::release_auto`);
//! this file gathers their facts (the build records, the quiet timer, git's count of what
//! landed) and starts the build through the same `releases::commands::start` the owner uses,
//! with the trigger `nightly` or `drained`. A build started here is private: nothing in this
//! file publishes.
//!
//! An `after_run` schedule (decision 3988) also reads the runs of its workflow, at most every
//! [`LOOK_TTL_MS`] and with conditional requests, and starts a build pinned to the commit the
//! newest green run of its name tested.

use crate::ci_watch::Memory;
use crate::config::{ProjectCfg, ReleaseWindowMode};
use crate::daemon::Daemon;
use crate::releases::commands::{landed_since_cached, start, train_name, StartReq};
use crate::releases::githost::{fetch_base, work_between};
use crate::releases::version::Repo;
use crate::schedule::{row_name, ReleaseSpec, Spec};
use mason_adapters::github::WorkflowRun;
use mason_core::release_auto::{
    decide, newer_passed, outlook, AfterRun, Facts, Newest, Settings, Source, Tested, Trigger,
    Verdict, AFTER_RUN,
};
use mason_core::*;
use mason_landing::git;
use mason_store::ScheduleRow;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

/// How long git's count of what landed is trusted.
const LANDED_TTL_MS: u64 = 10 * 60_000;
/// How long one read of an `after_run` workflow's runs is used.
pub const LOOK_TTL_MS: u64 = 10 * 60_000;

/// Where the runs of an `after_run` workflow come from: the project's `[ci]` repository on
/// GitHub, or a test's own list.
pub trait Runs: Send + Sync {
    /// The workflow file's runs on the branch.
    fn runs(&self, workflow: &str, branch: &str) -> Result<Vec<WorkflowRun>, String>;
}

/// What one read of the runs came to.
#[derive(Clone)]
struct Look {
    at: u64,
    of: AfterRun,
    /// The newest green run's commit that is on the base, or why it cannot be told.
    passed: Result<Option<String>, String>,
    /// The last (build's commit, tested commit) compared, and the answer.
    compared: Option<(String, String, bool)>,
}

/// What the `after_run` schedules keep in memory, by row name. A restart reads again; what a
/// build was pinned to is in its record, not here.
#[derive(Default)]
pub struct AfterState {
    source: Mutex<Option<Arc<dyn Runs>>>,
    /// The ETags of the reads.
    memory: Arc<Memory>,
    looks: Mutex<BTreeMap<String, Look>>,
    /// The commit the tick found due, for [`run`].
    due: Mutex<BTreeMap<String, String>>,
    /// The commit whose start was refused, and why.
    refused: Mutex<BTreeMap<String, (String, String)>>,
}

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl AfterState {
    /// Read the runs from `source` in place of GitHub (tests).
    pub fn set_source(&self, source: Arc<dyn Runs>) {
        *held(&self.source) = Some(source);
    }
}

/// The newest commit of the base a green run of the name tested.
fn passed_commit(d: &Daemon, project: &ProjectCfg, a: &AfterRun) -> Result<Option<String>, String> {
    let state = &d.release_cmds.after_run;
    let injected = held(&state.source).clone();
    let runs = match injected {
        Some(s) => s.runs(&a.workflow, &project.base)?,
        None => {
            let (gh, _) = crate::ci_watch::watched(project, "after_run", &state.memory)?;
            gh.workflow_file_runs(&a.workflow, &project.base)
                .map_err(|e| e.to_string())?
        }
    };
    let mut green: Vec<&WorkflowRun> = runs
        .iter()
        .filter(|r| r.title == a.run_name && r.status == "completed")
        .filter(|r| r.conclusion.as_deref() == Some("success"))
        .collect();
    if green.is_empty() {
        return Ok(None);
    }
    green.sort_by_key(|r| std::cmp::Reverse(r.id));
    let head = fetch_base(&Repo::from(project))?;
    Ok(green
        .iter()
        .find(|r| git::is_ancestor(&project.path, &r.sha, &head))
        .map(|r| r.sha.clone()))
}

/// What the runs say for the row, read again once [`LOOK_TTL_MS`] has passed.
fn tested(
    d: &Daemon,
    project: &ProjectCfg,
    row: &str,
    a: &AfterRun,
    newest: Option<&str>,
    now: u64,
) -> Tested {
    let state = &d.release_cmds.after_run;
    let kept = held(&state.looks)
        .get(row)
        .filter(|l| &l.of == a && now.saturating_sub(l.at) < LOOK_TTL_MS)
        .cloned();
    let mut look = kept.unwrap_or_else(|| Look {
        at: now,
        of: a.clone(),
        passed: passed_commit(d, project, a),
        compared: None,
    });
    let out = match &look.passed {
        Err(why) => Tested::Unreadable(why.clone()),
        Ok(None) => Tested::Nothing,
        Ok(Some(sha)) => {
            let descends = match (newest, &look.compared) {
                (None, _) => false,
                (Some(base), Some((b, s, yes))) if b == base && s == sha => *yes,
                (Some(base), _) => {
                    let yes = base != sha
                        && git::is_ancestor(&project.path, base, sha)
                        && work_between(&project.path, base, sha).is_ok_and(|n| n > 0);
                    look.compared = Some((base.to_string(), sha.clone(), yes));
                    yes
                }
            };
            Tested::Commit {
                sha: sha.clone(),
                descends,
            }
        }
    };
    held(&state.looks).insert(row.to_string(), look);
    out
}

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
                    after_run: None,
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
        base_sha: r.base_sha.clone(),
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
    let name = row_name(&project.id, &spec.name);
    let tested = rel
        .settings
        .after_run
        .as_ref()
        .filter(|_| rel.settings.enabled);
    let tested = tested.map(|a| {
        let newest = newest.as_ref().map(|n| n.base_sha.as_str());
        self::tested(d, project, &name, a, newest, now)
    });
    let refused = held(&d.release_cmds.after_run.refused).get(&name).cloned();
    Ok(Facts {
        tested,
        refused,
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
) -> Option<Trigger> {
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
    // While the nightly scheduler is on, `at` starts nothing by itself (task 4291).
    let mut settings = rel.settings.clone();
    // Nor does `after_run`: the scheduler says when its tested commit is built (task 4296).
    let on = d.cfg.release_window.mode == ReleaseWindowMode::On;
    let night =
        (on && (settings.nightly_at.is_some() || settings.after_run.is_some())).then(|| {
            settings.nightly_at = None;
            crate::release_night::outlook(d, project, rel.train.as_deref(), now)
        });
    let verdict = match decide(&settings, &f) {
        Verdict::Build(Trigger::AfterRun) if on => {
            Verdict::Wait("builds in the nightly release window".into())
        }
        v => v,
    };
    let train = rel.train.as_deref();
    let verdict = crate::release_night::others::drain_hold(d, project, train, &f, verdict);
    match verdict {
        Verdict::Build(t) => {
            // "Skip tonight" also holds what the schedules start by themselves (task 4292).
            if crate::release_night::requests::skipped_now(d, &project.id, now, tz_min) {
                line("the owner asked to skip it tonight".into());
                return None;
            }
            if t == Trigger::AfterRun {
                line(outlook(&rel.settings, &f).unwrap_or_default());
                if let Some(sha) = newer_passed(&f) {
                    held(&d.release_cmds.after_run.due).insert(name.clone(), sha.to_string());
                }
            } else {
                line(format!("starting a {} build", t.name()));
            }
            crate::introspect::set_trigger(d, &name, t.name());
            Some(t)
        }
        Verdict::Wait(say) => {
            line(match night {
                // A refusal of the night's start is the reason to show.
                Some(Some(why)) => why,
                Some(None) if !settings.when_drained && settings.after_run.is_none() => {
                    "builds in the nightly release window".into()
                }
                _ => say,
            });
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
    let state = &d.release_cmds.after_run;
    let pinned = held(&state.due).remove(&key);
    let pinned = pinned.filter(|_| trigger == AFTER_RUN);
    // Never the tip in place of the tested commit.
    if trigger == AFTER_RUN && pinned.is_none() {
        return "not started: the tested commit is no longer known".into();
    }
    let req = StartReq {
        project: project.id.clone(),
        train: rel.train.clone(),
        trigger: Some(trigger.clone()),
        pinned: pinned.clone(),
        ..Default::default()
    };
    match start(d, &req) {
        Ok(v) => {
            held(&state.refused).remove(&key);
            format!(
                "started build {} ({trigger})",
                v["build"].as_u64().unwrap_or(0)
            )
        }
        Err(r) => {
            if let Some(sha) = pinned {
                held(&d.intro.outlooks).insert(key.clone(), r.reason.clone());
                held(&state.refused).insert(key, (sha, r.reason.clone()));
            }
            format!("not started: {}", r.reason)
        }
    }
}
