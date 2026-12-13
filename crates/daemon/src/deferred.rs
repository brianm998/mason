// SPDX-License-Identifier: GPL-3.0-or-later

//! A deferred answer to a failed task's diagnosis card (#2518): the owner picks option N now and
//! asks for it to be carried out when another task lands. The card is checked at once (hash,
//! option, who answers), the wait is stored, the card stays pending, and the task's automatic
//! retry is held. When the blocker lands, [`pass`] carries the option out through the normal
//! owner answer path, with the same refusals. If the card changed, the option is refused, or the
//! blocker will not land, the wait ends with an owner alert and the card stays for the owner:
//! nothing retries by itself and recovery is not asked.

use crate::attention::{self, Refusal};
use crate::daemon::now_ms;
use crate::Daemon;
use mason_core::{State, TaskId};
use mason_store::DeferredRow;
use serde_json::{json, Value};
use std::sync::Arc;

const WAITING: &str = "waiting";
const ENDED: &str = "ended";

/// The row for `task`, if any.
fn row_of(d: &Daemon, task: u64) -> Option<DeferredRow> {
    d.store
        .deferred_answers()
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.task == task)
}

/// Is there a deferred answer still waiting for `task`?
pub fn waiting(d: &Daemon, task: u64) -> bool {
    row_of(d, task).is_some_and(|r| r.status == WAITING)
}

/// The automatic retry of `task` is held while its deferred answer waits.
pub fn held(d: &Daemon, task: u64) -> bool {
    waiting(d, task)
}

/// Drop the task's deferred answer, if any (a new answer was given, or the owner dropped it).
pub fn clear(d: &Daemon, task: u64) {
    if row_of(d, task).is_some() {
        let _ = d.store.clear_deferred_answer(task);
        d.poke();
    }
}

/// `mason task answer <id> <option> --after <blocker>`: check the answer as any answer is checked
/// (owner, card hash, a numbered option), and that the blocker is an open task, then store it.
/// The option's carry-out is not tried here: it may be refused today and allowed when the
/// blocker has landed. An earlier deferred answer for the task is replaced.
pub fn answer_later(
    d: &Arc<Daemon>,
    task: TaskId,
    answer: &str,
    hash: &str,
    who: &str,
    context: Option<&str>,
    blocker: u64,
) -> Result<String, Refusal> {
    let _gate = crate::diagnose::decide_gate();
    let w = d.world().map_err(|e| (500, e.to_string()))?;
    let t = w
        .tasks
        .get(&task)
        .ok_or((404, format!("no task #{}", task.0)))?;
    if t.state != State::Failed {
        return Err((
            409,
            format!(
                "task #{} is not failed: only a failed task's card can take a deferred answer",
                task.0
            ),
        ));
    }
    let row = crate::diagnose::pending_card(d, t);
    let Some((card, current)) = row.as_ref().and_then(crate::diagnose::row_card) else {
        return Err((409, format!("task #{} has no open question", task.0)));
    };
    if !attention::is_owner(d, who) {
        return Err((
            403,
            format!("{who:?} is not the owner's identity; only the owner's answer counts"),
        ));
    }
    if hash != current {
        return Err((
            409,
            "stale: that card has changed since you looked (it was answered, replaced or asked again). Look at the current one.".into(),
        ));
    }
    if card.multi_select {
        return Err((
            400,
            "a deferred answer picks one option, not several".into(),
        ));
    }
    let option = card
        .pick(answer)
        .and_then(|o| card.options.iter().position(|x| std::ptr::eq(x, o)))
        .ok_or((
            400,
            "a deferred answer picks an option by number or label, not in free words".to_string(),
        ))?;
    let context = context.map(str::trim).filter(|c| !c.is_empty());
    if context.is_some_and(|c| c.chars().count() > attention::CONTEXT_MAX) {
        return Err((
            400,
            format!(
                "the context is at most {} characters",
                attention::CONTEXT_MAX
            ),
        ));
    }
    let other = w
        .tasks
        .get(&TaskId(blocker))
        .ok_or((400, format!("no task #{blocker}")))?;
    if blocker == task.0 || matches!(other.state, State::Landed | State::Canceled | State::Failed) {
        return Err((400, format!("#{blocker} is not an open task to wait for")));
    }
    if matches!(other.state, State::Proposed | State::Deferred) {
        return Err((
            400,
            format!(
                "#{blocker} is {:?}: it waits for the owner, so waiting for it would never end",
                other.state
            ),
        ));
    }
    let diagnosis = row.as_ref().map_or(0, |r| r.id);
    drop(w);
    d.store
        .set_deferred_answer(&DeferredRow {
            task: task.0,
            blocker,
            option,
            hash: current,
            diagnosis,
            who: who.to_string(),
            context: context.unwrap_or_default().to_string(),
            status: WAITING.into(),
            why: String::new(),
            at_ms: now_ms(),
        })
        .map_err(|e| (500, e.to_string()))?;
    attention::intervene(
        d,
        "answer_deferred",
        Some(task),
        who,
        &format!("option {} after #{blocker}", option + 1),
        "",
    );
    d.poke();
    Ok(format!(
        "option {} will be applied when #{blocker} lands",
        option + 1
    ))
}

/// `mason task answer <id> --cancel-wait`: drop the task's deferred answer. The card stays.
pub fn cancel_wait(d: &Arc<Daemon>, task: TaskId, who: &str) -> Result<String, Refusal> {
    if !attention::is_owner(d, who) {
        return Err((
            403,
            format!("{who:?} is not the owner's identity; only the owner's answer counts"),
        ));
    }
    if row_of(d, task.0).is_none() {
        return Err((409, format!("task #{} has no deferred answer", task.0)));
    }
    let _gate = crate::diagnose::decide_gate();
    clear(d, task.0);
    Ok("the deferred answer is dropped; the card stays".into())
}

fn end(d: &Daemon, row: &DeferredRow, why: &str) {
    tracing::info!(task = row.task, blocker = row.blocker, %why, "a deferred answer ended");
    let _ = d.store.end_deferred_answer(row.task, why);
    d.poke();
}

/// One pass over the waiting answers (called with the other `wait_for` waits).
pub fn pass(d: &Arc<Daemon>) {
    let Ok(w) = d.world() else { return };
    for row in d.store.deferred_answers().unwrap_or_default() {
        let Some(t) = w.tasks.get(&TaskId(row.task)) else {
            let _ = d.store.clear_deferred_answer(row.task);
            continue;
        };
        if t.state != State::Failed {
            let _ = d.store.clear_deferred_answer(row.task);
            continue;
        }
        if row.status != WAITING {
            continue;
        }
        let same_card = crate::diagnose::pending_card(d, t)
            .as_ref()
            .and_then(crate::diagnose::row_card)
            .is_some_and(|(_, h)| h == row.hash);
        if !same_card {
            end(
                d,
                &row,
                "the card was replaced or settled since you picked an option, so nothing was applied",
            );
            continue;
        }
        match w.tasks.get(&TaskId(row.blocker)).map(|b| b.state) {
            Some(State::Landed) => {
                let context = (!row.context.is_empty()).then_some(row.context.as_str());
                if let Err((_, msg)) = attention::answer_with(
                    d,
                    TaskId(row.task),
                    &(row.option + 1).to_string(),
                    &row.hash,
                    &row.who,
                    context,
                ) {
                    end(
                        d,
                        &row,
                        &format!("option {} was refused: {msg}", row.option + 1),
                    );
                }
                // On success the answer clears the row.
            }
            Some(State::Canceled | State::Deferred | State::Failed) | None => {
                end(
                    d,
                    &row,
                    &format!(
                        "#{} will not land (it is canceled, deferred, failed or gone)",
                        row.blocker
                    ),
                );
            }
            _ => {}
        }
    }
}

/// Alerts for answers whose wait ended: the card is still the owner's.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    d.store
        .deferred_answers()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.status == ENDED)
        .map(|r| {
            (
                format!("deferred:{}", r.task),
                "needs_you".to_string(),
                format!(
                    "Task #{}: your deferred answer (option {} after #{}) was not applied: {}. \
                     The card is still open; answer it with `mason task answer {} <option>`.",
                    r.task,
                    r.option + 1,
                    r.blocker,
                    r.why,
                    r.task
                ),
            )
        })
        .collect()
}

/// `waiting: {task, option}` on the card JSON of a task whose answer waits.
pub fn overlay(d: &Daemon, task: TaskId, hash: &str, v: &mut Value) {
    if let Some(r) = row_of(d, task.0).filter(|r| r.status == WAITING && r.hash == hash) {
        v["waiting"] = json!({"task": r.blocker, "option": r.option + 1});
    }
}
