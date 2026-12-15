// SPDX-License-Identifier: GPL-3.0-or-later
//! The testing pause (#2811): an owner-only, per-project, self-ending record that fast-tracks
//! a set of tasks through landing. Each task of the set gets an open `tests:all` debt whose
//! reason names the pause, so a batch of them runs only lint and the build floor and the full
//! run is owed. Scope `landing` makes the debt count only while the task is in landing (its
//! own test step still runs its suites); scope `all` skips the test step's suites as well.
//!
//! The pause ends by hand, at its expiry (at most [`MAX_HOURS`] h), or, for `until_empty`,
//! when the whole set has landed or left. Ending moots the debts of tasks that have not
//! landed (they are tested normally from then on); the debts of landed tasks stay owed.

use crate::daemon::{now_ms, Daemon};
use mason_core::{EventKind, ProjectId, State, TaskId, Timestamp};
use mason_store::TestingPause;
use serde_json::{json, Value};
use std::sync::Arc;

/// The longest a pause may last.
pub const MAX_HOURS: u64 = 24;
/// The batch size landing forms at during a pause when the owner names none.
pub const DEFAULT_BATCH: u64 = 32;
/// The largest batch size a pause may name.
pub const MAX_BATCH: u64 = 200;
pub const SCOPES: [&str; 2] = ["landing", "all"];
pub const SETS: [&str; 4] = ["waiting", "waiting_and_testing", "until_empty", "list"];

/// The prefix of the reason of every debt a pause records: `testing pause #N (scope)`.
fn reason_of(id: u64, scope: &str) -> String {
    format!("testing pause #{id} ({scope})")
}

/// Whether a debt's reason says it is a landing-only testing-pause debt.
pub fn landing_only_reason(reason: &str) -> bool {
    reason.starts_with("testing pause #") && reason.ends_with("(landing)")
}

fn source_prefix(id: u64) -> String {
    format!("testing pause #{id} (")
}

fn tasks_in(d: &Daemon, pid: ProjectId, states: &[State]) -> Vec<u64> {
    let Ok(w) = d.world() else { return vec![] };
    let mut v: Vec<u64> = w
        .tasks
        .values()
        .filter(|t| t.project == pid && states.contains(&t.state))
        .map(|t| t.id.0)
        .collect();
    v.sort_unstable();
    v
}

/// Give a task the pause's debt, once. False if it already had a `tests:all` debt or is done.
fn ensure_debt(d: &Arc<Daemon>, p: &TestingPause, task: u64) -> bool {
    let Ok(w) = d.world() else { return false };
    let Some(t) = w.tasks.get(&TaskId(task)) else {
        return false;
    };
    if t.project.0 != p.project || matches!(t.state, State::Landed | State::Canceled) {
        return false;
    }
    let Some(proj) = d.project(t.project) else {
        return false;
    };
    if crate::suites::immune(d, TaskId(task)).is_some() {
        return false;
    }
    d.store
        .add_debt(
            task,
            &proj.id,
            crate::suites::ALL_TESTS,
            &reason_of(p.id, &p.scope),
            &p.started_by,
            true,
            now_ms(),
        )
        .is_ok()
}

/// The open, unexpired pause of a project, if any: what batching reads (#2812).
pub fn active(d: &Daemon, pid: ProjectId) -> Option<TestingPause> {
    d.store
        .open_testing_pause(pid.0)
        .ok()
        .flatten()
        .filter(|p| p.live_at(now_ms()))
}

/// The batch note while a pause is on: what the batch line and `BatchDetail` say.
pub fn note(p: &TestingPause) -> String {
    format!(
        "testing paused: lint and build only, batches of {}, whole runs paused",
        p.batch_size
    )
}

/// The owner starts a pause for `hours` (1 to 24), with the default batch size.
#[allow(clippy::too_many_arguments)]
pub fn start(
    d: &Arc<Daemon>,
    pid: ProjectId,
    scope: &str,
    set: &str,
    task_ids: &[u64],
    hours: u64,
    reason: &str,
    who: &str,
    now: u64,
) -> Result<TestingPause, (u16, String)> {
    start_sized(
        d,
        pid,
        scope,
        set,
        task_ids,
        hours,
        reason,
        who,
        now,
        DEFAULT_BATCH,
    )
}

/// [`start`] with the batch size landing forms at while the pause is on (1 to [`MAX_BATCH`]).
#[allow(clippy::too_many_arguments)]
pub fn start_sized(
    d: &Arc<Daemon>,
    pid: ProjectId,
    scope: &str,
    set: &str,
    task_ids: &[u64],
    hours: u64,
    reason: &str,
    who: &str,
    now: u64,
    batch_size: u64,
) -> Result<TestingPause, (u16, String)> {
    if !crate::attention::is_owner(d, who) {
        return Err(crate::selfguard::refuse_not_owner(d, who));
    }
    let proj = d.project(pid).ok_or((404, "no such project".to_string()))?;
    if !SCOPES.contains(&scope) {
        return Err((400, "scope is `landing` or `all`".into()));
    }
    if !SETS.contains(&set) {
        return Err((
            400,
            "set is `waiting`, `waiting_and_testing`, `until_empty` or `list`".into(),
        ));
    }
    if !(1..=MAX_HOURS).contains(&hours) {
        return Err((400, format!("hours must be 1 to {MAX_HOURS}")));
    }
    if !(1..=MAX_BATCH).contains(&batch_size) {
        return Err((400, format!("batch_size must be 1 to {MAX_BATCH}")));
    }
    if reason.trim().is_empty() {
        return Err((400, "say why testing is paused".to_string()));
    }
    refresh(d, pid);
    if let Some(open) = d.store.open_testing_pause(pid.0).ok().flatten() {
        return Err((
            409,
            format!("testing pause #{} is already on; end it first", open.id),
        ));
    }
    let members: Vec<u64> = match set {
        "waiting" | "until_empty" => tasks_in(d, pid, &[State::Landing]),
        "waiting_and_testing" => tasks_in(d, pid, &[State::Landing, State::Testing, State::Review]),
        _ => {
            if task_ids.is_empty() {
                return Err((400, "set `list` needs the task ids".into()));
            }
            let w = d.world().map_err(|e| (500, e.to_string()))?;
            for t in task_ids {
                match w.tasks.get(&TaskId(*t)) {
                    Some(x) if x.project == pid => {}
                    _ => return Err((400, format!("task #{t} is not a task of this project"))),
                }
            }
            let mut v = task_ids.to_vec();
            v.sort_unstable();
            v.dedup();
            v
        }
    };
    let expires = now + hours * 3_600_000;
    let id = d
        .store
        .start_testing_pause(
            pid.0, who, reason, now, expires, scope, set, &members, batch_size,
        )
        .map_err(|e| (500, e.to_string()))?;
    let pause = d
        .store
        .testing_pause(id)
        .ok()
        .flatten()
        .ok_or((500, "the pause was not recorded".to_string()))?;
    for t in &members {
        ensure_debt(d, &pause, *t);
    }
    let _ = d.emit(EventKind::TestingPauseStarted {
        project: pid,
        pause: id,
        by: who.to_string(),
        scope: scope.to_string(),
        set: set.to_string(),
        expires_at: Timestamp(expires),
        reason: reason.to_string(),
        tasks: members.iter().map(|t| TaskId(*t)).collect(),
    });
    crate::attention::intervene(
        d,
        "testing_pause",
        None,
        who,
        &format!(
            "{}: testing paused for {hours} h (scope {scope}, set {set}, {} task(s)): {reason}",
            proj.id,
            members.len()
        ),
        "",
    );
    d.poke();
    Ok(pause)
}

/// End the project's open pause. `who`: the owner who ended it by hand, or `None` when it ended
/// itself (`how` then says `expired` or `empty`). False if none was open.
pub fn end(
    d: &Arc<Daemon>,
    pid: ProjectId,
    who: Option<&str>,
    how: &str,
) -> Result<bool, (u16, String)> {
    if let Some(w) = who {
        if !crate::attention::is_owner(d, w) {
            return Err(crate::selfguard::refuse_not_owner(d, w));
        }
    }
    let Some(p) = d.store.open_testing_pause(pid.0).ok().flatten() else {
        return Ok(false);
    };
    let now = now_ms();
    if !d
        .store
        .end_testing_pause(p.id, now, how)
        .map_err(|e| (500, e.to_string()))?
    {
        return Ok(false);
    }
    // Tasks that did not land are tested normally from now on; landed ones stay owed.
    let prefix = source_prefix(p.id);
    if let Ok(debts) = d.store.debts(None, true) {
        let landed: std::collections::HashSet<u64> = d
            .world()
            .map(|w| {
                w.tasks
                    .values()
                    .filter(|t| t.state == State::Landed)
                    .map(|t| t.id.0)
                    .collect()
            })
            .unwrap_or_default();
        for x in debts {
            if x.scope == crate::suites::ALL_TESTS
                && x.reason.starts_with(&prefix)
                && !landed.contains(&x.task)
            {
                let _ = d.store.moot_debt(x.id, now, "testing pause ended");
            }
        }
    }
    let _ = d.emit(EventKind::TestingPauseEnded {
        project: pid,
        pause: p.id,
        how: how.to_string(),
    });
    crate::attention::intervene(
        d,
        "testing_pause_end",
        None,
        who.unwrap_or("mason"),
        &format!("testing pause #{} ended ({how})", p.id),
        "",
    );
    d.poke();
    Ok(true)
}

/// End a pause that has expired or, for `until_empty`, whose set is done. Cheap when none is open.
pub fn refresh(d: &Arc<Daemon>, pid: ProjectId) {
    let Some(p) = d.store.open_testing_pause(pid.0).ok().flatten() else {
        return;
    };
    if !p.live_at(now_ms()) {
        let _ = end(d, pid, None, "expired");
        return;
    }
    if p.set_kind == "until_empty" && !p.tasks.is_empty() && left(d, &p) == 0 {
        let any_landing = !tasks_in(d, pid, &[State::Landing]).is_empty();
        if !any_landing {
            let _ = end(d, pid, None, "empty");
        }
    }
}

/// A task of a project has reached landing (called before it joins the queue).
pub fn on_enter(d: &Arc<Daemon>, pid: ProjectId, task: TaskId) {
    refresh(d, pid);
    let Some(p) = d.store.open_testing_pause(pid.0).ok().flatten() else {
        return;
    };
    if p.set_kind == "until_empty" {
        if ensure_debt(d, &p, task.0) {
            let _ = d.store.testing_pause_add_task(p.id, task.0);
        }
    } else if p.tasks.contains(&task.0) {
        ensure_debt(d, &p, task.0);
    }
}

fn count(d: &Daemon, p: &TestingPause) -> (usize, usize) {
    let Ok(w) = d.world() else { return (0, 0) };
    let landed = p
        .tasks
        .iter()
        .filter(|t| {
            w.tasks
                .get(&TaskId(**t))
                .is_some_and(|x| x.state == State::Landed)
        })
        .count();
    (landed, left(d, p))
}

/// Tasks of the set still in flight (not landed, not canceled).
fn left(d: &Daemon, p: &TestingPause) -> usize {
    let Ok(w) = d.world() else { return 0 };
    p.tasks
        .iter()
        .filter(|t| {
            w.tasks
                .get(&TaskId(**t))
                .is_some_and(|x| !matches!(x.state, State::Landed | State::Canceled))
        })
        .count()
}

/// The project's latest pause as clients read it.
pub fn status_json(d: &Arc<Daemon>, pid: ProjectId) -> Value {
    refresh(d, pid);
    match d.store.latest_testing_pause(pid.0).ok().flatten() {
        None => json!({"on": false, "state": "none"}),
        Some(p) => {
            let on = p.live_at(now_ms());
            let (landed, left) = count(d, &p);
            json!({
                "on": on,
                "state": if on { "on" } else { "ended" },
                "id": p.id,
                "by": p.started_by,
                "reason": p.reason,
                "scope": p.scope,
                "set": p.set_kind,
                "started_at": p.started_at,
                "expires_at": p.expires_at,
                "ended_at": p.ended_at,
                "end_reason": p.end_reason,
                "tasks": p.tasks,
                "set_size": p.tasks.len(),
                "batch_size": p.batch_size,
                "landed": landed,
                "left": left,
            })
        }
    }
}
