// SPDX-License-Identifier: GPL-3.0-or-later

//! Paying a debt files a repay task (#3119, throughput plan D1).
//!
//! `mason debt run <id>` and the monitor's Pay button used to put the debt on an in-memory queue
//! that one thread drained at the debts rank, behind all task work and stopped whenever a task
//! waited for a runner. Now the payment is a task: "Repay debt #N: <scope> of #T". It starts at
//! the definition's test step (as a submitted branch does), carries its acceptance criteria in its
//! body, and its test step runs exactly the suites the debt owes ([`repay_job`]):
//!
//! - green pays the debt, with what ran as the proof, and closes the task with no change to land;
//! - red sends the task to its develop step with the failing output; an agent fixes it, the task
//!   lands like any task, and the fixed run pays the debt.
//!
//! The run is task work: it takes the rank of the task's test step and is never stopped for
//! waiting work. One repay task is open per debt: asking again names it.
//!
//! The debt budget (#3301) keeps a share of the local slots and runner units for repay runs while
//! they wait, however much task work is queued ([`share_at`]); [`file_due`] files as many repay
//! tasks as that share can run, and files a failed one again after a backoff.

use crate::daemon::Daemon;
use crate::jobs::Ctx;
use mason_core::*;
use mason_definition::graph::Outcome;
use mason_landing::git;
use serde_json::{json, Value};
use std::sync::Arc;

/// The task override that names the debt a task repays (its presence marks a repay task).
pub const DEBT: &str = "repay.debt";

/// The debt a repay task pays.
pub fn debt_of(d: &Daemon, task: u64) -> Option<u64> {
    d.store
        .task_overrides(task)
        .ok()?
        .into_iter()
        .find(|(k, _)| k == DEBT)
        .and_then(|(_, v)| v.parse().ok())
}

/// Is this a repay task?
pub fn is_repay(d: &Daemon, task: u64) -> bool {
    debt_of(d, task).is_some()
}

/// The open repay task of `debt`, if any: one that is not landed or canceled.
pub fn open_task_for(d: &Daemon, debt: u64) -> Option<u64> {
    let want = debt.to_string();
    let w = d.world().ok()?;
    let mut ids: Vec<u64> = d
        .store
        .task_overrides_for_key(DEBT)
        .ok()?
        .into_iter()
        .filter(|(_, v)| *v == want)
        .map(|(t, _)| t)
        .filter(|t| {
            w.tasks
                .get(&TaskId(*t))
                .is_some_and(|task| !task.state.is_terminal())
        })
        .collect();
    ids.sort_unstable();
    ids.first().copied()
}

/// The task override that marks a failed repay task the daemon canceled to file a fresh one.
pub const RETRIED: &str = "repay.retried";

const HOUR_MS: u64 = 3_600_000;

/// The wait before a failed repay task is filed again, by how many repay tasks the debt has had:
/// `base_h` hours after the first, doubling with each, at most eight times `base_h` (6 h, 12 h,
/// 24 h, 48 h).
pub fn backoff_ms(attempts: u32, base_h: u64) -> u64 {
    let doublings = attempts.saturating_sub(1).min(3);
    base_h.max(1).saturating_mul(HOUR_MS) << doublings
}

/// What to do about a debt that has had repay tasks before (#3301).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retry {
    /// Leave it: the owner canceled the last one, or it is not over.
    Never,
    /// Not yet: the backoff ends at this time (epoch ms).
    At(u64),
    /// File a new one now.
    Now,
}

/// The decision for a debt whose latest repay task is in `state` since `entered_ms`, after
/// `attempts` repay tasks. A failed one is filed again once the backoff has passed; one the owner
/// canceled never is (the Pay button still works); one the daemon canceled for a retry is filed
/// again at once. `now` is the clock.
pub fn retry_decision(
    state: State,
    entered_ms: u64,
    attempts: u32,
    retried: bool,
    now: u64,
    base_h: u64,
) -> Retry {
    match state {
        State::Failed => {
            let at = entered_ms.saturating_add(backoff_ms(attempts, base_h));
            if now >= at {
                Retry::Now
            } else {
                Retry::At(at)
            }
        }
        State::Canceled if retried => Retry::Now,
        _ => Retry::Never,
    }
}

/// The share of capacity held for debt work now, and why (#3301).
#[derive(Clone, Debug, PartialEq)]
pub struct Share {
    pub share: f64,
    pub night: bool,
    pub open: u64,
    pub busy: bool,
}

impl Share {
    /// The sentence `mason debt list` and `mason status` show, e.g.
    /// "night, 1,050 open: 0.60 of slots for debt".
    pub fn line(&self) -> String {
        let mut why = vec![if self.night { "night" } else { "day" }.to_string()];
        if self.busy {
            why.push("queue busy".to_string());
        }
        format!(
            "{}, {} open: {:.2} of slots for debt",
            why.join(", "),
            thousands(self.open),
            self.share
        )
    }

    /// The share as whole percent of units, for the scheduler.
    pub fn pct(&self) -> u32 {
        (self.share * 100.0).round().clamp(0.0, 100.0) as u32
    }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Is `now_ms` inside the night window, at a local offset of `offset_min` minutes from UTC?
pub fn is_night(b: &crate::config::DebtBudget, now_ms: u64, offset_min: i32) -> bool {
    let local = (now_ms / 60_000) as i64 + i64::from(offset_min);
    let m = local.rem_euclid(1440) as u32;
    let (s, e) = (b.night_start_min, b.night_end_min);
    if s < e {
        m >= s && m < e
    } else {
        m >= s || m < e
    }
}

/// The share of capacity held for debt work (#3301): the base share of the time of day, grown
/// linearly from the base at `scale_at` open debts to twice it at four times that, capped at
/// `max_share`. While task work waits for more than is free (`busy`) it keeps `busy_floor` of the
/// grown share, and never less than the base share. `now_ms` is the clock; `offset_min` the local
/// offset from UTC.
pub fn share_at(
    b: &crate::config::DebtBudget,
    now_ms: u64,
    offset_min: i32,
    open: u64,
    busy: bool,
) -> Share {
    let night = is_night(b, now_ms, offset_min);
    let base = if night {
        b.min_share_night
    } else {
        b.min_share_day
    };
    let span = (3 * b.scale_at) as f64;
    let over = open.saturating_sub(b.scale_at) as f64;
    let factor = 1.0 + (over / span).min(1.0);
    let grown = (base * factor).min(b.max_share).max(base);
    let share = if busy {
        (grown * b.busy_floor).max(base)
    } else {
        grown
    };
    Share {
        share,
        night,
        open,
        busy,
    }
}

/// The line `mason debt list` and `mason status` show for the debt budget.
pub fn budget_line(d: &Daemon) -> String {
    match d.cfg.debt_pay {
        crate::config::DebtPay::Settle => "paid by greens only (pay = settle)".to_string(),
        crate::config::DebtPay::Repay => current_share(d).line(),
    }
}

/// The share now, measured from the open debts and the local queue.
pub fn current_share(d: &Daemon) -> Share {
    let now = crate::daemon::now_ms();
    let open = d.store.debts(None, true).map_or(0, |r| r.len() as u64);
    let q = d.broker.debt_queue();
    let busy = q.task_waiting as u32 > q.free;
    share_at(
        &d.cfg.debt_budget,
        now,
        crate::localtime::offset_min_at(now),
        open,
        busy,
    )
}

/// How many repay tasks may be open: what the reserved share can run, at least the configured
/// `max_repay_tasks`.
pub fn task_limit(configured: usize, share: f64, slots: u32) -> usize {
    configured.max((share * f64::from(slots)).floor() as usize)
}

/// Hand the scheduler the current share (`None` while there is no debt) and return it.
pub fn apply_share(d: &Daemon) -> Share {
    let sh = current_share(d);
    // Debts paid by greens only reserve nothing.
    let hold = sh.open > 0 && d.cfg.debt_pay == crate::config::DebtPay::Repay;
    d.broker.set_debt_share(hold.then(|| sh.pct()));
    sh
}

/// File repay tasks for debts still open `repay_after` after their task landed, oldest first,
/// while fewer than the budget's limit of repay tasks are open (`max_repay_tasks`, or what the
/// reserved share can run: #3141, #3301). A debt whose repay task failed is filed again after a
/// backoff; one the owner canceled is left to the owner's Pay button. Returns the tasks filed.
pub fn file_due(d: &Arc<Daemon>) -> Vec<u64> {
    if d.cfg.debt_pay != crate::config::DebtPay::Repay {
        apply_share(d);
        return vec![];
    }
    let Ok(rows) = d.store.debts(None, true) else {
        return vec![];
    };
    let Ok(w) = d.world() else {
        return vec![];
    };
    let share = apply_share(d);
    let limit = task_limit(
        d.cfg.max_repay_tasks,
        share.share,
        d.broker.debt_queue().slots,
    );
    // A testing pause of scope `all` starts no new repay task while it is on (#3233).
    let paused = |project: &str| {
        d.project_id_by_name(project)
            .and_then(|pid| crate::testing_pause::active(d, pid))
            .is_some_and(|p| p.scope == "all")
    };
    let tasks: Vec<(u64, String)> = d.store.task_overrides_for_key(DEBT).unwrap_or_default();
    let retried: std::collections::BTreeSet<u64> = d
        .store
        .task_overrides_for_key(RETRIED)
        .unwrap_or_default()
        .into_iter()
        .map(|(t, _)| t)
        .collect();
    // A failed repay task waits for its retry and holds no place.
    let is_open = |t: u64| {
        w.tasks
            .get(&TaskId(t))
            .is_some_and(|x| !x.state.is_terminal() && x.state != State::Failed)
    };
    let mut open = tasks.iter().filter(|(t, _)| is_open(*t)).count();
    let now = crate::daemon::now_ms();
    let after = d.cfg.repay_after.as_millis() as u64;
    let mut rows = rows;
    rows.sort_by_key(|r| r.id);
    let mut filed = vec![];
    for row in rows {
        if open >= limit {
            break;
        }
        if paused(&row.project) {
            continue;
        }
        let want = row.id.to_string();
        let mine: Vec<u64> = tasks
            .iter()
            .filter(|(_, v)| *v == want)
            .map(|(t, _)| *t)
            .collect();
        // Open already.
        if mine.iter().any(|t| is_open(*t)) {
            continue;
        }
        let mut to_cancel = None;
        if let Some(last) = mine.iter().max().and_then(|t| w.tasks.get(&TaskId(*t))) {
            // Tried before: only a failure (or a retry the daemon began) is filed again.
            match retry_decision(
                last.state,
                last.state_entered_at.0,
                mine.len() as u32,
                retried.contains(&last.id.0),
                now,
                d.cfg.debt_budget.retry_backoff_h,
            ) {
                Retry::Now => to_cancel = (last.state == State::Failed).then_some(last.id),
                Retry::At(_) | Retry::Never => continue,
            }
        }
        let Some(landed) = crate::suites::debt_landed_at_ms(d, &row) else {
            continue;
        };
        if now.saturating_sub(landed) < after {
            continue;
        }
        if let Some(old) = to_cancel {
            // The failed task gives way to a fresh one; the mark tells it from the owner's cancel.
            let _ = d
                .store
                .set_task_override(old.0, RETRIED, "1", "daemon", now);
            let _ = d.emit(EventKind::Canceled {
                task: old,
                delete_branch: true,
            });
        }
        if let Some(t) = request(d, row.id, "auto repay")["repay_task"]
            .as_u64()
            .filter(|_| open_task_for(d, row.id).is_some())
        {
            tracing::info!(
                debt = row.id,
                task = t,
                retry = to_cancel.is_some(),
                "filed a repay task for an old open debt"
            );
            filed.push(t);
            open += 1;
        }
    }
    filed
}

/// The title of the task that repays `row`.
pub fn title_for(row: &mason_store::DebtRow) -> String {
    format!("Repay debt #{}: {} of #{}", row.id, row.scope, row.task)
}

/// The task's text: what is owed and what shows it is paid.
pub fn body_for(row: &mason_store::DebtRow, suites: &[String], base: &str) -> String {
    let owed = if suites.is_empty() {
        format!("the debt's scope `{}`", row.scope)
    } else {
        suites
            .iter()
            .map(|s| format!("suite `{s}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    // What the skip recorded it owes, one criterion each; an older debt owes its scope.
    let listed = crate::suites::owed_bullets(&row.owed);
    let list: String = listed.iter().map(|b| format!("- {b}.\n")).collect();
    let owed_line = if listed.is_empty() {
        format!(
            "- {owed} are green on a commit of {base} that contains task #{task}'s landing.\n",
            task = row.task
        )
    } else {
        format!(
            "- Each of these holds on a commit of {base} that contains task #{task}'s landing \
             (task #{task}'s head when skipped: {head}):\n{list}",
            task = row.task,
            head = if row.head.is_empty() {
                "unknown"
            } else {
                &row.head
            },
        )
    };
    format!(
        "Repay debt #{id} ({scope}) that task #{task} left owed: {reason}\n\n\
         This task starts at the test step. The test step runs exactly what is owed.\n\n\
         **Acceptance criteria**\n\
         {owed_line}\
         - Green pays debt #{id} with the run as its proof and closes this task with no change to land.\n\
         - Red sends this task to develop with the failing output: fix it so the owed tests pass; \
         the fix lands like any task and the run that follows pays the debt.\n",
        id = row.id,
        scope = row.scope,
        task = row.task,
        reason = if row.reason.is_empty() {
            "(no reason recorded)"
        } else {
            row.reason.trim()
        },
    )
}

/// File the repay task of debt `id`, or name the one that is open. The answer carries
/// `repay_task` and `filed`.
pub fn request(d: &Arc<Daemon>, id: u64, who: &str) -> Value {
    let row = match d.store.debt(id) {
        Ok(Some(r)) => r,
        Ok(None) => return json!({"paid": false, "detail": "no such debt"}),
        Err(e) => return json!({"paid": false, "detail": e.to_string()}),
    };
    if row.status == "waived" {
        return json!({"paid": true, "detail": "already waived"});
    }
    if row.status != "open" {
        return json!({"paid": true, "detail": "already paid"});
    }
    let Some(pid) = d.project_id_by_name(&row.project) else {
        return json!({"paid": false, "detail": "its project is gone"});
    };
    // Nothing may admit the task between its filing and the branch it gets.
    d.with_admission_held(|| {
        if let Some(t) = open_task_for(d, id) {
            return json!({
                "repay_task": t,
                "filed": false,
                "detail": format!("repay task #{t} is already open for debt #{id}"),
            });
        }
        match file(d, pid, &row, who) {
            Ok(t) => json!({
                "repay_task": t,
                "filed": true,
                "detail": format!("filed repay task #{t} for debt #{id}"),
            }),
            Err(e) => json!({"paid": false, "detail": e}),
        }
    })
}

fn file(
    d: &Arc<Daemon>,
    pid: ProjectId,
    row: &mason_store::DebtRow,
    who: &str,
) -> Result<u64, String> {
    let p = d
        .project(pid)
        .ok_or_else(|| "its project is gone".to_string())?
        .clone();
    if p.remote.is_some() {
        let _ = d.fetch_remote(pid);
    }
    let base = p.base_ref();
    let tip = git::rev_parse(&p.path, &base).map_err(|e| format!("cannot read {base}: {e}"))?;
    let suites = crate::suites::debt_suite_names(d, pid, &row.scope);
    let filing = json!({
        "title": title_for(row),
        "body": body_for(row, &suites, &base),
        "explored": true,
        "priority": "normal",
    });
    let (task, _) =
        crate::http::file_request(d, pid, &filing, TrustSource::Owner).map_err(|(_, j)| {
            j.0["error"]
                .as_str()
                .unwrap_or("the filing was refused")
                .to_string()
        })?;
    let task = task.ok_or_else(|| "the task was not created".to_string())?;
    let own = p.branch(task);
    if let Err(e) = git::run(&p.path, &["branch", &own, &tip]) {
        let _ = d.emit(EventKind::Canceled {
            task: TaskId(task),
            delete_branch: true,
        });
        return Err(format!("cannot make {own}: {e}"));
    }
    let now = crate::daemon::now_ms();
    let by = if who.is_empty() { "unknown" } else { who };
    d.store
        .set_task_override(task, DEBT, &row.id.to_string(), by, now)
        .map_err(|e| e.to_string())?;
    Ok(task)
}

/// The test step of a repay task: run what the debt owes and settle it by the result.
pub(crate) fn repay_job(c: &Ctx, debt: u64) {
    let d = &c.d;
    let base = c.project.base_ref();
    let head = git::rev_parse(&c.project.path, &c.branch).unwrap_or_default();
    // Commits an agent added after a red run: the fixed branch is what runs, and it lands.
    let fixed =
        !head.is_empty() && git::commits_ahead(&c.project.path, &base, &head).unwrap_or(0) > 0;
    match d.store.debt(debt) {
        Ok(Some(r)) if r.status == "open" => {}
        Ok(Some(r)) => {
            return closed_or_green(c, fixed, &format!("debt #{debt} is already {}", r.status))
        }
        Ok(None) => return c.fail(format!("debt #{debt} does not exist")),
        Err(e) => return c.fail(e.to_string()),
    }
    let rank = match (d.world(), d.current_def(c.project_id)) {
        (Ok(w), def) => w
            .tasks
            .get(&c.task)
            .map(|t| d.rank_for(t, &def, &c.step.name)),
        _ => None,
    };
    let Some(rank) = rank else {
        return c.fail("the task is gone".to_string());
    };
    let mut run = crate::suites::RepayRun {
        task: c.task,
        rank: rank.repaying(),
        rev: fixed.then(|| head.clone()),
        again: false,
    };
    // Only flaky or quarantined tests kept a run red: it is made again here, from test, with no
    // develop round and no charged failure (#3534). What was green is kept.
    let limit: u32 = std::env::var("MASON_REPAY_FLAKY_RETRIES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let mut retried = 0;
    let paid = loop {
        match crate::suites::pay_repay(d, debt, &run) {
            Err(e) if e.starts_with(crate::suites::PAY_FLAKY) && retried < limit => {
                retried += 1;
                run.again = true;
                let note = format!("{e} (retry {retried} of {limit})");
                d.progress_report(c.run, |p, now| p.set_message(&note, now));
            }
            other => break other,
        }
    };
    match paid {
        Ok(how) => closed_or_green(c, fixed, &how),
        Err(e) if e == crate::suites::PAY_CANCELLED => {}
        // Scripts that never started are no red: the debt stays open, no fix task is sent.
        Err(e) if e.starts_with(crate::suites::PAY_UNFINISHED) => {
            c.release_lease();
            c.fail(e);
        }
        // Still so after the retries: the task parks, naming the tests, rather than loop.
        Err(e) if e.starts_with(crate::suites::PAY_FLAKY) => {
            c.release_lease();
            c.fail(format!(
                "parked: {} repay runs in a row were red only on flaky or quarantined tests, \
                 which need their own fix tasks.\n\n{e}",
                retried + 1
            ));
        }
        Err(e) if e.starts_with("still owed") => {
            // Red only on tests the known-red ledger holds with an open fix task: the task
            // waits for that fix instead of going to develop (#3126).
            if let Some(fix) = ledger_fix_for(c, &e) {
                let then = json!({"action": "retry", "step": c.step.name}).to_string();
                let why = format!(
                    "red only on tests the known-red ledger holds; waits for fix task #{fix} to land"
                );
                if d.store
                    .add_diagnosis_wait(c.task.0, fix, 0, crate::daemon::now_ms(), Some(&then))
                    .is_ok()
                {
                    c.release_lease();
                    c.fail(format!("{why}\n\n{e}"));
                    return;
                }
            }
            let feedback = format!(
                "Repay debt #{debt} ran what the debt owes and it is red.\n\n{e}\n\n\
                 Fix the code so these pass; the fix lands like any task and the run that \
                 follows pays the debt."
            );
            c.release_lease();
            c.conclude(Outcome::Red, e, Some(feedback));
        }
        Err(e) => c.fail(e),
    }
}

/// The failing tests a red repay run names (its `failing tests:` and `excused tests:` lines).
pub(crate) fn failing_tests(text: &str) -> Vec<String> {
    let mut v: Vec<String> = text
        .lines()
        .filter_map(|l| {
            l.strip_prefix("failing tests: ")
                .or_else(|| l.strip_prefix("excused tests: "))
        })
        .flat_map(|l| l.split(", ").map(|t| t.trim().to_string()))
        .collect();
    v.dedup();
    v
}

/// The open fix task to wait for when every failing test of `text` is held by the known-red
/// ledger with an open fix task; `None` when any red is outside the ledger or has no open fix.
pub(crate) fn ledger_fix_for(c: &Ctx, text: &str) -> Option<u64> {
    let d = &c.d;
    let tests = failing_tests(text);
    if tests.is_empty() {
        return None;
    }
    let project = d.project(c.project_id)?.id.clone();
    let now = crate::daemon::now_ms();
    let w = d.world().ok()?;
    let rows = d.store.ledger().ok()?;
    let mut first = None;
    for t in &tests {
        let fix = rows
            .iter()
            .filter(|r| {
                r.test == *t
                    && r.expires_at > now
                    && r.source != "owner"
                    && r.source != "flaky"
                    && (r.project.is_empty() || r.project == project)
            })
            .filter_map(|r| r.fix_task)
            .find(|n| {
                *n != c.task.0
                    && w.tasks.get(&TaskId(*n)).is_some_and(|x| {
                        !matches!(x.state, State::Landed | State::Canceled | State::Failed)
                    })
            })?;
        first.get_or_insert(fix);
    }
    first
}

/// Paid: with nothing on the branch the task closes with no change; with a fix on it the task
/// goes on to landing.
fn closed_or_green(c: &Ctx, fixed: bool, how: &str) {
    c.release_lease();
    if fixed {
        c.conclude(Outcome::Green, how.to_string(), None);
    } else {
        c.emit(EventKind::ClosedNoChange {
            task: c.task,
            reason: how.to_string(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> mason_store::DebtRow {
        mason_store::DebtRow {
            id: 7,
            task: 12,
            project: "p".into(),
            scope: "suite:unit".into(),
            reason: "forced".into(),
            status: "open".into(),
            ..Default::default()
        }
    }

    use crate::config::DebtBudget;

    const H: u64 = 3_600_000;
    // 2026-12-19 12:00 UTC, a Saturday.
    const NOON: u64 = 1_797_681_600_000;

    #[test]
    fn share_is_larger_at_night() {
        let b = DebtBudget::default();
        let day = share_at(&b, NOON, 0, 100, false);
        let night = share_at(&b, NOON + 12 * H, 0, 100, false);
        assert!(!day.night && night.night);
        assert_eq!((day.share, night.share), (0.10, 0.40));
        // The window wraps midnight and the local offset moves it: 12:00 UTC is 05:00 at -7 h.
        assert!(share_at(&b, NOON, -7 * 60, 100, false).night);
        assert!(!share_at(&b, NOON + 11 * H, -7 * 60, 100, false).night);
        assert!(share_at(&b, NOON + 11 * H, -7 * 60, 100, false).share < 0.2);
        assert_eq!(day.line(), "day, 100 open: 0.10 of slots for debt");
    }

    #[test]
    fn share_scales_with_open_debts_and_caps() {
        let b = DebtBudget::default();
        let at = |open, night: bool| {
            share_at(&b, NOON + if night { 12 * H } else { 0 }, 0, open, false).share
        };
        assert_eq!(at(0, false), 0.10);
        assert_eq!(at(200, false), 0.10);
        assert!((at(500, false) - 0.15).abs() < 1e-9);
        assert!((at(800, false) - 0.20).abs() < 1e-9);
        assert!(
            (at(5000, false) - 0.20).abs() < 1e-9,
            "twice the base at most"
        );
        // Night: 0.40 doubles to 0.80 but max_share caps it.
        assert!((at(300, true) - 0.4 * (1.0 + 100.0 / 600.0)).abs() < 1e-9);
        assert_eq!(at(500, true), 0.60);
        assert_eq!(at(1050, true), 0.60);
        assert_eq!(
            share_at(&b, NOON + 12 * H, 0, 1050, false).line(),
            "night, 1,050 open: 0.60 of slots for debt"
        );
        // Busy: a fraction of the grown share, never below the base share.
        let busy = share_at(&b, NOON + 12 * H, 0, 1050, true);
        assert!((busy.share - 0.40).abs() < 1e-9, "{busy:?}");
        let floor0 = DebtBudget {
            busy_floor: 0.0,
            ..b.clone()
        };
        assert_eq!(share_at(&floor0, NOON, 0, 5000, true).share, 0.10);
        // The reserved share sets how many repay tasks may be open, never fewer than configured.
        assert_eq!(task_limit(3, 0.6, 10), 6);
        assert_eq!(task_limit(3, 0.1, 10), 3);
    }

    #[test]
    fn a_failed_repay_is_refiled_after_backoff() {
        let t0 = NOON;
        let at = |attempts, now| retry_decision(State::Failed, t0, attempts, false, now, 6);
        assert_eq!(at(1, t0 + 6 * H - 1), Retry::At(t0 + 6 * H));
        assert_eq!(at(1, t0 + 6 * H), Retry::Now);
        assert_eq!(at(2, t0 + 11 * H), Retry::At(t0 + 12 * H));
        assert_eq!(at(2, t0 + 12 * H), Retry::Now);
        assert_eq!(backoff_ms(3, 6), 24 * H);
        assert_eq!(backoff_ms(4, 6), 48 * H);
        assert_eq!(backoff_ms(9, 6), 48 * H, "capped at 48 h");
        // A retry the daemon began (it canceled the failed task) goes on at once.
        assert_eq!(
            retry_decision(State::Canceled, t0, 2, true, t0, 6),
            Retry::Now
        );
    }

    #[test]
    fn an_owner_canceled_repay_is_not_refiled() {
        for now in [NOON, NOON + 100 * H, NOON + 10_000 * H] {
            assert_eq!(
                retry_decision(State::Canceled, NOON, 1, false, now, 6),
                Retry::Never
            );
        }
        // Nor is one that is still going or already landed.
        assert_eq!(
            retry_decision(State::Testing, NOON, 1, false, NOON + 99 * H, 6),
            Retry::Never
        );
        assert_eq!(
            retry_decision(State::Landed, NOON, 1, false, NOON + 99 * H, 6),
            Retry::Never
        );
    }

    #[test]
    fn the_title_names_the_debt_its_scope_and_its_task() {
        assert_eq!(title_for(&row()), "Repay debt #7: suite:unit of #12");
    }

    #[test]
    fn the_body_lists_the_owed_suites_as_acceptance_criteria() {
        let b = body_for(&row(), &["unit".to_string()], "origin/develop");
        assert!(
            b.contains("Acceptance criteria") && b.contains("suite `unit`"),
            "{b}"
        );
        assert!(b.contains("contains task #12's landing"), "{b}");
        let none = body_for(&row(), &[], "origin/develop");
        assert!(none.contains("`suite:unit`"), "{none}");
    }
}
