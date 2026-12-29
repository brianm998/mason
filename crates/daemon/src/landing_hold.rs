// SPDX-License-Identifier: GPL-3.0-or-later

//! A hold on one task's landing (task 4179): `mason task hold <id>`, lifted with `--off`.
//! Landing sets one itself when two runs in a row were cut off with no test failing (decision
//! 4168). Everything before landing goes on; only landing waits. The hold is kept in
//! `task_overrides` under [`KEY`] (the reason as value), so it survives a restart, and it has no
//! expiry: something outside MASON must happen first.

use crate::daemon::{now_ms, Daemon};
use mason_core::{State, TaskId};
use std::sync::Arc;

/// The `task_overrides` key. `mason task override` refuses it (`check_override`), so only the
/// owner's route and [`after_timeouts`] set it, and only the owner clears it.
pub const KEY: &str = "landing_hold";
/// The class of the wait a held task shows.
pub const CLASS: &str = "landing-hold";

/// A hold on a task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hold {
    pub by: String,
    pub reason: String,
    pub since_ms: u64,
}

impl Hold {
    /// `held from landing by <who>: <reason>`.
    pub fn text(&self) -> String {
        if self.reason.is_empty() {
            format!("held from landing by {}", self.by)
        } else {
            format!("held from landing by {}: {}", self.by, self.reason)
        }
    }
}

/// The hold on `task`, if there is one.
pub fn of(d: &Daemon, task: TaskId) -> Option<Hold> {
    d.store
        .task_override_row(task.0, KEY)
        .ok()
        .flatten()
        .map(|(reason, by, since_ms)| Hold {
            by,
            reason,
            since_ms,
        })
}

/// Hold a member of a batch that proved nothing: it was cut off twice. The batch queues it no
/// more, so this does not restart its step.
pub(crate) fn after_timeouts(d: &Daemon, task: TaskId, reason: &str) {
    if let Err(error) = d
        .store
        .set_task_override(task.0, KEY, reason, "MASON", now_ms())
    {
        tracing::warn!(task = task.0, %error, "could not hold the task after two timeouts");
    }
}

/// Why Land now and force are refused for a held task.
pub fn refusal(task: TaskId, h: &Hold) -> String {
    let id = task.0;
    format!(
        "task #{id} is {}; lift the hold first with `mason task hold {id} --off`",
        h.text()
    )
}

/// Hold `task` from landing. A task that is queued leaves the queue; a member of a running batch
/// leaves it the way a retried member does, and the rest verify again. Refused, with an HTTP
/// status and a reason, when the task has ended or its push has begun: a "held" answer is never
/// given for a change that then lands.
pub fn set(
    d: &Arc<Daemon>,
    task: TaskId,
    who: &str,
    reason: &str,
) -> Result<String, (u16, String)> {
    let internal = |e: String| (500, e);
    let w = d.world().map_err(|e| internal(e.to_string()))?;
    let t = w
        .tasks
        .get(&task)
        .ok_or_else(|| (404, format!("no task #{}", task.0)))?;
    let id = task.0;
    if t.state.is_terminal() {
        return Err((
            409,
            format!("task #{id} has ended: there is nothing to hold"),
        ));
    }
    let landing = t.state == State::Landing;
    let project = d.project(t.project);
    // A push that happened before a restart, not yet recorded as a landing.
    if let Some(p) = project.filter(|_| landing) {
        let head = d
            .landing
            .head_of(task)
            .or_else(|| mason_landing::git::rev_parse(&p.path, &p.branch(id)).ok());
        if head.is_some_and(|h| mason_landing::git::is_ancestor(&p.path, &h, &p.base_ref())) {
            return Err((
                409,
                format!("task #{id} is already on {}: it cannot be held", p.base),
            ));
        }
    }
    let waiting_on_it = w.waits.get(&task).is_some_and(|x| x.class_name() == CLASS);
    drop(w);
    let previous = of(d, task);
    let stored = d.landing.unless_pushing(task, || {
        d.store
            .set_task_override(id, KEY, reason, who, now_ms())
            .map_err(|e| e.to_string())
    });
    let in_batch = match stored {
        None => {
            return Err((
                409,
                format!("task #{id} cannot be held: its push has begun"),
            ))
        }
        Some((in_batch, stored)) => {
            stored.map_err(internal)?;
            in_batch
        }
    };
    if in_batch && !waiting_on_it {
        if let Err(e) = crate::http::restart_landing_step(d, task) {
            // It is still a member: say so instead of leaving a hold the batch cannot honour.
            let _ = match &previous {
                Some(p) => d
                    .store
                    .set_task_override(id, KEY, &p.reason, &p.by, p.since_ms),
                None => d.store.clear_task_override(id, KEY).map(|_| ()),
            };
            return Err(internal(format!(
                "task #{id} could not leave its batch: {e}"
            )));
        }
    }
    crate::attention::intervene(
        d,
        "landing_hold",
        Some(task),
        who,
        "held from landing",
        reason,
    );
    d.landing.wake();
    d.poke();
    Ok(if in_batch && !waiting_on_it {
        format!("Task #{id} is held from landing: it left its batch, and the rest verify again")
    } else {
        format!("Task #{id} is held from landing; every step before landing goes on")
    })
}

/// Lift the hold on `task`.
pub fn lift(d: &Arc<Daemon>, task: TaskId, who: &str) -> Result<String, (u16, String)> {
    let id = task.0;
    let cleared = d
        .store
        .clear_task_override(id, KEY)
        .map_err(|e| (500, e.to_string()))?;
    if cleared == 0 {
        return Ok(format!("Task #{id} is not held from landing"));
    }
    crate::attention::intervene(
        d,
        "landing_hold_lifted",
        Some(task),
        who,
        "the hold on landing was lifted",
        "",
    );
    d.landing.wake();
    d.poke();
    Ok(format!("Task #{id} is no longer held from landing"))
}
