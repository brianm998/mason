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

/// File repay tasks for debts still open `repay_after` after their task landed, oldest first,
/// while fewer than `max_repay_tasks` repay tasks are open (#3141, throughput plan D4). A debt
/// whose earlier repay task failed or was canceled is left to the owner's Pay button. Returns
/// the tasks filed.
pub fn file_due(d: &Arc<Daemon>) -> Vec<u64> {
    let Ok(rows) = d.store.debts(None, true) else {
        return vec![];
    };
    let Ok(w) = d.world() else {
        return vec![];
    };
    // A testing pause of scope `all` starts no new repay task while it is on (#3233).
    let paused = |project: &str| {
        d.project_id_by_name(project)
            .and_then(|pid| crate::testing_pause::active(d, pid))
            .is_some_and(|p| p.scope == "all")
    };
    let tasks: Vec<(u64, String)> = d.store.task_overrides_for_key(DEBT).unwrap_or_default();
    let is_open = |t: u64| {
        w.tasks
            .get(&TaskId(t))
            .is_some_and(|x| !x.state.is_terminal())
    };
    let mut open = tasks.iter().filter(|(t, _)| is_open(*t)).count();
    let now = crate::daemon::now_ms();
    let after = d.cfg.repay_after.as_millis() as u64;
    let mut rows = rows;
    rows.sort_by_key(|r| r.id);
    let mut filed = vec![];
    for row in rows {
        if open >= d.cfg.max_repay_tasks {
            break;
        }
        if paused(&row.project) {
            continue;
        }
        let want = row.id.to_string();
        // Open already, or tried before and left to the owner.
        if tasks.iter().any(|(_, v)| *v == want) {
            continue;
        }
        let Some(landed) = crate::suites::debt_landed_at_ms(d, &row) else {
            continue;
        };
        if now.saturating_sub(landed) < after {
            continue;
        }
        if let Some(t) = request(d, row.id, "auto repay")["repay_task"]
            .as_u64()
            .filter(|_| open_task_for(d, row.id).is_some())
        {
            tracing::info!(debt = row.id, task = t, "filed a repay task for an old open debt");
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
        format!("- {owed} are green on a commit of {base} that contains task #{task}'s landing.\n", task = row.task)
    } else {
        format!(
            "- Each of these holds on a commit of {base} that contains task #{task}'s landing \
             (task #{task}'s head when skipped: {head}):\n{list}",
            task = row.task,
            head = if row.head.is_empty() { "unknown" } else { &row.head },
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
    let (task, _) = crate::http::file_request(d, pid, &filing, TrustSource::Owner).map_err(
        |(_, j)| {
            j.0["error"]
                .as_str()
                .unwrap_or("the filing was refused")
                .to_string()
        },
    )?;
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
    let fixed = !head.is_empty() && git::commits_ahead(&c.project.path, &base, &head).unwrap_or(0) > 0;
    match d.store.debt(debt) {
        Ok(Some(r)) if r.status == "open" => {}
        Ok(Some(r)) => return closed_or_green(c, fixed, &format!("debt #{debt} is already {}", r.status)),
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
    let run = crate::suites::RepayRun {
        task: c.task,
        rank,
        rev: fixed.then(|| head.clone()),
    };
    match crate::suites::pay_repay(d, debt, &run) {
        Ok(how) => closed_or_green(c, fixed, &how),
        Err(e) if e == crate::suites::PAY_CANCELLED => {}
        // Scripts that never started are no red: the debt stays open, no fix task is sent.
        Err(e) if e.starts_with(crate::suites::PAY_UNFINISHED) => {
            c.release_lease();
            c.fail(e);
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

    #[test]
    fn the_title_names_the_debt_its_scope_and_its_task() {
        assert_eq!(title_for(&row()), "Repay debt #7: suite:unit of #12");
    }

    #[test]
    fn the_body_lists_the_owed_suites_as_acceptance_criteria() {
        let b = body_for(&row(), &["unit".to_string()], "origin/develop");
        assert!(b.contains("Acceptance criteria") && b.contains("suite `unit`"), "{b}");
        assert!(b.contains("contains task #12's landing"), "{b}");
        let none = body_for(&row(), &[], "origin/develop");
        assert!(none.contains("`suite:unit`"), "{none}");
    }
}
