// SPDX-License-Identifier: GPL-3.0-or-later

//! The release-fix loop (task 1705, decision 1825), off unless the train's `[train.fix]` turns
//! it on. For the newest build of a train that went red in the project's own code or gate it
//! files one fix task with the failing log, follows the task until it lands, then starts one
//! new build (same version, next build number; the runner re-checks the gate), and stops after
//! the capped number of attempts with an alert.
//!
//! It keeps no state of its own: the task is found by the marker in its body, the new build by
//! its trigger, and the attempts by walking the triggers back. A repeat pass, or one after a
//! restart, files and starts nothing twice.

use super::alerts::{class_of, failure_text, key, stop_key, KIND};
use super::runner::{Job, Runner};
use crate::landing::Landing;
use mason_adapter_api::release_provider::{RunRef, NEVER_GOT_A_RUNNER};
use mason_core::*;
use mason_engine::World;
use mason_releases::failure::{fix_next, FixStep, FixTask};
use mason_releases::Train;

/// Marks a fix task in its body, and a fix build in its trigger.
const TASK_MARK: &str = "release-fix-of:";
const TRIGGER: &str = "release-fix:";

/// What one pass did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Done {
    pub filed: Vec<ReleaseId>,
    pub started: Vec<u64>,
    pub stopped: Vec<ReleaseId>,
}

fn task_of<'a>(w: &'a World, r: &BuildRecord) -> Option<&'a Task> {
    let mark = format!("{TASK_MARK} {}", r.id.0);
    w.tasks
        .values()
        .filter(|t| t.project == r.project && t.body.lines().any(|l| l == mark))
        .max_by_key(|t| t.id)
}

/// The fix task of build `release` (its record id), when there is one: the newest task carrying
/// the marker.
pub(crate) fn fix_task_of(w: &World, release: u64) -> Option<&Task> {
    task_of(w, w.releases.get(&ReleaseId(release))?)
}

fn task_state(t: Option<&Task>) -> FixTask {
    match t.map(|t| t.state) {
        None => FixTask::None,
        Some(State::Landed) => FixTask::Landed,
        Some(State::Canceled) => FixTask::Dead,
        Some(_) => FixTask::Open,
    }
}

fn trigger_of(r: &BuildRecord) -> Option<u64> {
    r.trigger.strip_prefix(TRIGGER)?.trim().parse().ok()
}

/// How many fix builds led to `r`.
fn attempts(w: &World, r: &BuildRecord) -> u32 {
    let mut n = 0;
    let mut cur = r;
    while let Some(from) = trigger_of(cur) {
        n += 1;
        match w.releases.get(&ReleaseId(from)) {
            Some(prev) if n < 100 => cur = prev,
            _ => break,
        }
    }
    n
}

fn rebuilt(w: &World, r: &BuildRecord) -> bool {
    w.releases
        .values()
        .any(|x| x.project == r.project && x.trigger == format!("{TRIGGER}{}", r.id.0))
}

fn body_of(runner: &Runner, r: &BuildRecord) -> String {
    let (step, reason) = failure_text(r);
    let mut log = String::new();
    if let Some(run) = r.runs.iter().rev().find(|x| x.step == "build") {
        if let Ok(s) = runner.provider.poll(&RunRef(run.run_id.clone())) {
            log = s.log_tail.unwrap_or_default();
        }
    }
    format!(
        "Build {} of the `{}` train (version {}, tag {}) failed at step `{}`: {}\n\n\
         Fix the cause in this repository. When this task lands MASON checks the release gate \
         and builds {} again with the next build number.\n\n\
         Failing log:\n```\n{}\n```\n\n{TASK_MARK} {}\n{}\n",
        r.build,
        r.train,
        r.version,
        r.tag,
        step.unwrap_or("(none)"),
        reason,
        r.version,
        log.trim(),
        r.id.0,
        crate::redfix::mark_line(&crate::redfix::release_signature(
            &r.train,
            &r.build.to_string()
        ))
    )
}

/// One pass over the newest build of every train `train_of` knows. `train_of` gives the train
/// as the base commit configures it now (`None`: no such train).
pub fn pass(
    runner: &Runner,
    landing: &Landing,
    train_of: &dyn Fn(ProjectId, &str) -> Option<Train>,
) -> Result<Done, String> {
    let w = runner.ledger.world()?;
    let mut done = Done::default();
    let mut newest: Vec<&BuildRecord> = vec![];
    for r in w.releases.values() {
        match newest
            .iter_mut()
            .find(|x| x.project == r.project && x.train == r.train)
        {
            Some(x) if x.build < r.build => *x = r,
            Some(_) => {}
            None => newest.push(r),
        }
    }
    for r in newest {
        let Some(class) = class_of(r) else { continue };
        // No runner took the jobs: there is no code to fix (task 3734).
        // A job that failed on its own (`name: failed`) is still code to fix.
        let reason = failure_text(r).1;
        if reason.contains(NEVER_GOT_A_RUNNER)
            && !reason.split("; ").any(|j| j.ends_with(": failed"))
        {
            continue;
        }
        let Some(train) = train_of(r.project, &r.train) else {
            continue;
        };
        let task = task_of(&w, r);
        let step = fix_next(
            &train.fix,
            class,
            attempts(&w, r),
            task_state(task),
            rebuilt(&w, r),
        );
        match step {
            FixStep::Idle | FixStep::Wait => {}
            FixStep::FileTask => {
                runner.ledger.emit(EventKind::TaskFiled {
                    project: r.project,
                    title: format!(
                        "Release {} build {} failed ({}): fix it",
                        r.train,
                        r.build,
                        class.name()
                    ),
                    body: body_of(runner, r),
                    priority: Priority::Urgent,
                    trust: TrustSource::OwnerAgent,
                    explored: false,
                    proposed: false,
                    blockers: vec![],
                    not_before: None,
                })?;
                done.filed.push(r.id);
            }
            FixStep::Stop => {
                let why = if task_state(task) == FixTask::Dead {
                    "its fix task was canceled".to_string()
                } else {
                    format!("{} fix build(s) were tried", attempts(&w, r))
                };
                landing.raise(
                    r.project,
                    &stop_key(r),
                    KIND,
                    &format!(
                        "Release {} build {}: the release-fix loop stopped ({why}); the owner must act: {}",
                        r.train,
                        r.build,
                        class.sentence()
                    ),
                );
                done.stopped.push(r.id);
            }
            FixStep::Rebuild => {
                // The failure is answered by a new build: its alert goes with the attempt.
                landing.clear(r.project, &key(r));
                landing.clear(r.project, &stop_key(r));
                let job = Job {
                    project: r.project,
                    train,
                    trigger: format!("{TRIGGER}{}", r.id.0),
                    version: Some(r.version.clone()),
                    ci_override: None,
                    pinned: None,
                };
                match runner.start(&job) {
                    Ok(f) => done.started.push(f.build),
                    Err(e) => return Err(e.to_string()),
                }
            }
        }
    }
    Ok(done)
}
