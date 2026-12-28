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
//!
//! #2813: a pause ends, for every set, once each task of its set has landed or left landing, by
//! hand, or at its expiry. Ending starts one full test of the project at the base tip with the
//! trigger `testing-pause` (the project's `full-ci` schedule, forced; without one, every suite
//! of the batch and clients tiers whole). Green: the pause's debts are paid and one info card
//! says so. Red: the schedule's own ticket filing has filed the fixes, and one needs_you card
//! names them. While a pause is on, a standing card shows its progress and a spoken reminder
//! repeats ([`REMIND_EVERY_MS`]), with a spoken warning an hour before it expires.

use crate::daemon::{now_ms, Daemon};
use mason_core::{full_test, EventKind, ProjectId, State, TaskId, Timestamp};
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
    start_full_test(d, pid);
    d.poke();
    Ok(true)
}

/// Start the one full test that follows a pause, on its own thread (it runs for as long as the
/// project's full test does). The record is a `full_tests` row with trigger `testing-pause`.
fn start_full_test(d: &Arc<Daemon>, pid: ProjectId) {
    let d2 = d.clone();
    let _ = std::thread::Builder::new()
        .name("testing-pause-full".into())
        .spawn(move || {
            let said = run_full_test(&d2, pid);
            tracing::info!("testing pause full test: {said}");
        });
}

/// The project's full-CI schedule (named `full-ci`, else the first `ci` one), by name.
pub fn full_schedule(d: &Daemon, pid: ProjectId) -> Option<String> {
    let specs = d.project(pid)?.schedules();
    let is_full = |k: &str| k == "ci" || k == "suites";
    specs
        .iter()
        .find(|s| s.name == "full-ci" && is_full(&s.kind))
        .or_else(|| specs.iter().find(|s| s.kind == "ci"))
        .map(|s| s.name.clone())
}

/// Run the full test now, forced (not deferred by `when_quiet` or the full-CI runner share).
fn run_full_test(d: &Arc<Daemon>, pid: ProjectId) -> String {
    let Some(project) = d.project(pid).cloned() else {
        return "no such project".into();
    };
    match full_schedule(d, pid) {
        Some(name) => {
            let row = crate::schedule::row_name(&project.id, &name);
            // Another run of the schedule may be going: wait for it (a minute at a time, up to
            // six hours) rather than lose the full test.
            let mut tries = 0;
            loop {
                match crate::introspect::run_now_as(d, &row, full_test::TESTING_PAUSE, true) {
                    Err(e) if e.ends_with("is already running") && tries < 360 => {
                        tries += 1;
                        if d.is_shutting_down() {
                            return e;
                        }
                        std::thread::sleep(std::time::Duration::from_secs(60));
                    }
                    Ok(said) => return said,
                    Err(e) => return e,
                }
            }
        }
        None => crate::ci_schedule::run_testing_pause_suites(d, &project),
    }
}

/// A full test with trigger `testing-pause` has ended. Green: pay the debts of the pause that
/// asked for it and say so. Anything else leaves them owed (the schedule has filed the fixes).
pub fn full_finished(d: &Daemon, pid: ProjectId, row: &mason_store::FullTestRow, verdict: &str) {
    let Some(p) = d.store.latest_testing_pause(pid.0).ok().flatten() else {
        return;
    };
    if verdict != full_test::GREEN {
        return;
    }
    let now = now_ms();
    let prefix = source_prefix(p.id);
    let how = format!(
        "paid by the full test of {} (testing pause #{})",
        full_test::short(&row.commit),
        p.id
    );
    let mut paid = 0;
    for x in d.store.debts(None, true).unwrap_or_default() {
        if x.scope == crate::suites::ALL_TESTS
            && x.reason.starts_with(&prefix)
            && d.store.pay_debt(x.id, now, &how).unwrap_or(false)
        {
            paid += 1;
        }
    }
    // A run with only warnings is recorded green: say what it is.
    let said = row.note.find(crate::warnred::WARNING).map_or_else(
        || "is green".to_string(),
        |at| format!("passed with a warning ({})", &row.note[at..]),
    );
    crate::attention::intervene(
        d,
        "testing_pause_green",
        None,
        "mason",
        &format!(
            "testing pause #{}: the full test of {} {said}; {paid} debt(s) paid",
            p.id,
            full_test::short(&row.commit)
        ),
        "",
    );
}

// ---- reminders and the standing card ---------------------------------------------------------

/// How often a spoken reminder repeats while a pause is on: 3 h. `MASON_TESTING_PAUSE_REMIND_S`
/// overrides it (seconds; 0 turns the reminders off).
pub const REMIND_EVERY_MS: u64 = 3 * 3_600_000;
/// The spoken warning before a pause expires.
pub const WARN_BEFORE_MS: u64 = 3_600_000;

fn remind_every() -> u64 {
    std::env::var("MASON_TESTING_PAUSE_REMIND_S")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(REMIND_EVERY_MS, |s| s * 1000)
}

/// Which reminder is due at `now` for a pause that began at `started`: 0 before the first, then
/// 1, 2, ... one per `every` ms. 0 when reminders are off.
pub fn reminder_round(started: u64, now: u64, every: u64) -> u64 {
    if every == 0 {
        return 0;
    }
    now.saturating_sub(started) / every
}

/// Whether the pre-expiry warning is due: within [`WARN_BEFORE_MS`] of `expires_at`, not past it,
/// and the pause is longer than that warning (a one-hour pause is not warned at its start).
pub fn warn_due(started: u64, expires_at: u64, now: u64) -> bool {
    expires_at.saturating_sub(started) > WARN_BEFORE_MS
        && now < expires_at
        && now + WARN_BEFORE_MS >= expires_at
}

/// The standing card's text.
pub fn card_text(project: &str, landed: usize, set_size: usize, clock: &str) -> String {
    format!(
        "{project}: testing pause on since {clock}: {landed} of {set_size} landed; testing resumes when the rest land",
    )
}

/// Queue the spoken reminder or warning that is due for each project's open pause. Each has its
/// own announcement key, so it is queued once however often this is called.
pub fn speak(d: &Arc<Daemon>, now: u64) {
    for (pid, proj) in d.projects() {
        let Some(p) = d.store.open_testing_pause(pid.0).ok().flatten() else {
            continue;
        };
        if !p.live_at(now) {
            continue;
        }
        let (landed, _) = count(d, &p);
        let round = reminder_round(p.started_at, now, remind_every());
        if round > 0 {
            let line = format!(
                "Testing is still paused on {}: {landed} of {} tasks have landed.",
                proj.id,
                p.tasks.len()
            );
            let _ = d.store.enqueue_announcement(
                &format!("testing-pause:{}:remind{round}", p.id),
                "notice",
                &line,
                false,
                true,
                now,
            );
        }
        if warn_due(p.started_at, p.expires_at, now) {
            let line = format!(
                "The testing pause on {} expires in about an hour, and then testing resumes.",
                proj.id
            );
            let _ = d.store.enqueue_announcement(
                &format!("testing-pause:{}:warn", p.id),
                "notice",
                &line,
                false,
                true,
                now,
            );
        }
    }
}

/// How long the green card stays after the full test ends.
const GREEN_CARD_MS: u64 = 24 * 3_600_000;

/// The cards a pause owns, as alerts `(key, kind, text)`: the standing one while it is on, a
/// note while its full test runs, the info card when that is green, and one needs_you card
/// naming the tickets when it is red.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let mut out = vec![];
    let now = now_ms();
    for (pid, proj) in d.projects() {
        if let Some(p) = d.store.open_testing_pause(pid.0).ok().flatten() {
            if p.live_at(now) {
                let (landed, _) = count(d, &p);
                out.push((
                    format!("testing-pause:{}", proj.id),
                    "notice".into(),
                    card_text(&proj.id, landed, p.tasks.len(), &clock_of(p.started_at)),
                ));
            }
        }
        let mut names: Vec<String> = proj.schedules().into_iter().map(|s| s.name).collect();
        names.push(crate::ci_schedule::TESTING_PAUSE_SCHEDULE.to_string());
        let mut rows: Vec<mason_store::FullTestRow> = names
            .iter()
            .flat_map(|n| d.store.full_tests(&proj.id, n).unwrap_or_default())
            .filter(|r| r.trigger == full_test::TESTING_PAUSE)
            .collect();
        rows.sort_by_key(|r| r.started_ms);
        let Some(r) = rows.last() else { continue };
        let short = full_test::short(&r.commit);
        if r.finished_ms == 0 {
            out.push((
                format!("testing-pause-run:{}", proj.id),
                "notice".into(),
                format!(
                    "{}: testing pause ended; the full test of {short} is running",
                    proj.id
                ),
            ));
        } else if r.verdict == full_test::GREEN && now < r.finished_ms + GREEN_CARD_MS {
            out.push((
                format!("testing-pause-green:{}", r.id),
                "notice".into(),
                format!(
                    "{}: testing pause over; the full test of {short} is green and its debts are paid",
                    proj.id
                ),
            ));
        } else if r.verdict != full_test::GREEN {
            let filed = if r.note.trim().is_empty() {
                "no tickets were filed".to_string()
            } else {
                r.note.trim().to_string()
            };
            out.push((
                format!("testing-pause-red:{}", r.id),
                "needs_you".into(),
                format!(
                    "{}: testing pause over; the full test of {short} was {}: {filed}",
                    proj.id,
                    if r.verdict.is_empty() {
                        "cut off"
                    } else {
                        &r.verdict
                    }
                ),
            ));
        }
    }
    out
}

fn clock_of(ms: u64) -> String {
    crate::ci_schedule::when_text(ms, now_ms())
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
    if !p.tasks.is_empty() && left(d, &p) == 0 {
        // An `until_empty` pause also waits for tasks that entered landing after it began.
        let any_landing =
            p.set_kind == "until_empty" && !tasks_in(d, pid, &[State::Landing]).is_empty();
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

/// A task is starting its test step (#2954). An `until_empty` pause of scope `all` covers it
/// as it covers tasks arriving in landing, so a queue-wide fast track needs no per-task skip.
pub fn on_test(d: &Arc<Daemon>, pid: ProjectId, task: TaskId) {
    let Some(p) = d.store.open_testing_pause(pid.0).ok().flatten() else {
        return;
    };
    if p.set_kind != "until_empty" || p.scope != "all" || !p.live_at(now_ms()) {
        return;
    }
    if p.tasks.contains(&task.0) {
        return;
    }
    if ensure_debt(d, &p, task.0) {
        let _ = d.store.testing_pause_add_task(p.id, task.0);
    }
}

/// `mason express on`: the queue-wide fast track (#2954), a testing pause of scope `landing`
/// and set `until_empty` with the batch overrides.
pub fn express_on(
    d: &Arc<Daemon>,
    pid: ProjectId,
    hours: u64,
    reason: &str,
    who: &str,
    now: u64,
) -> Result<TestingPause, (u16, String)> {
    start_sized(
        d,
        pid,
        "landing",
        "until_empty",
        &[],
        hours,
        reason,
        who,
        now,
        DEFAULT_BATCH,
    )
}

/// The line the landing view and `mason landing` show while a pause is on: when it began, how
/// many tasks it fast-tracks and when it ends.
pub fn express_line(since: &str, tasks: usize, until: &str) -> String {
    format!(
        "express on since {since}, {tasks} tasks fast-tracked, ends when the queue is empty or at {until}"
    )
}

/// The express line of a project with a live pause, for the landing view; `None` otherwise.
pub fn express_text(d: &Daemon, pid: ProjectId) -> Option<String> {
    let p = active(d, pid)?;
    Some(express_line(
        &clock_of(p.started_at),
        p.tasks.len(),
        &clock_of(p.expires_at),
    ))
}

pub(crate) fn count(d: &Daemon, p: &TestingPause) -> (usize, usize) {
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
                "line": if on {
                    Value::String(express_line(
                        &clock_of(p.started_at),
                        p.tasks.len(),
                        &clock_of(p.expires_at),
                    ))
                } else {
                    Value::Null
                },
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 3_600_000;

    #[test]
    fn reminders_come_every_interval_from_the_start() {
        let started = 1_000_000;
        assert_eq!(reminder_round(started, started, REMIND_EVERY_MS), 0);
        assert_eq!(
            reminder_round(started, started + 3 * H - 1, REMIND_EVERY_MS),
            0
        );
        assert_eq!(reminder_round(started, started + 3 * H, REMIND_EVERY_MS), 1);
        assert_eq!(reminder_round(started, started + 7 * H, REMIND_EVERY_MS), 2);
        // A configured cadence, and off.
        assert_eq!(reminder_round(started, started + 7 * H, H), 7);
        assert_eq!(reminder_round(started, started + 7 * H, 0), 0);
        // A clock before the start is round 0.
        assert_eq!(reminder_round(started, 0, REMIND_EVERY_MS), 0);
    }

    #[test]
    fn the_warning_comes_in_the_last_hour_only() {
        let (started, expires) = (0, 10 * H);
        assert!(!warn_due(started, expires, 8 * H));
        assert!(warn_due(started, expires, 9 * H));
        assert!(warn_due(started, expires, 10 * H - 1));
        assert!(!warn_due(started, expires, 10 * H));
        // A pause of an hour or less is not warned at its start.
        assert!(!warn_due(0, H, 0));
    }

    #[test]
    fn the_card_says_progress_and_when_testing_resumes() {
        assert_eq!(
            card_text("mason", 31, 84, "09:00"),
            "mason: testing pause on since 09:00: 31 of 84 landed; testing resumes when the rest land"
        );
    }
}
