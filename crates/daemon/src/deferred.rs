// SPDX-License-Identifier: GPL-3.0-or-later

//! A deferred answer to a failed task's diagnosis card (#2518): the owner picks option N now and
//! asks for it to be carried out when another task lands. The card is checked at once (hash,
//! option, who answers), the wait is stored, the card stays pending, and the task's automatic
//! retry is held. When the blocker lands, [`pass`] carries the option out through the normal
//! owner answer path, with the same refusals. If the card changed, the option is refused, or the
//! blocker will not land, the wait ends with an owner alert and the card stays for the owner:
//! nothing retries by itself and recovery is not asked.
//!
//! An agent's question waits the same way (task 4302): an option of its card names the tasks in
//! `wait_for`, and the owner picking it stores a row instead of answering. The task stays in
//! `needs_attention`; `diagnosis` holds the question's decision id, and the tasks are read from
//! the card. When all have landed the answer is delivered; if one will not land the card is the
//! owner's again.

use crate::attention::{self, Refusal};
use crate::daemon::now_ms;
use crate::Daemon;
use mason_core::{State, Task, TaskId};
use mason_engine::World;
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

/// Why `blocker` cannot be waited for by `me`, if it cannot.
pub fn blocker_problem(w: &World, me: Option<u64>, blocker: u64) -> Option<String> {
    let Some(other) = w.tasks.get(&TaskId(blocker)) else {
        return Some(format!("no task #{blocker}"));
    };
    if me == Some(blocker) || matches!(other.state, State::Landed | State::Canceled | State::Failed)
    {
        return Some(format!("#{blocker} is not an open task to wait for"));
    }
    // Nothing moves a proposed or deferred task by itself: waiting for it never ends.
    matches!(other.state, State::Proposed | State::Deferred).then(|| {
        format!(
            "#{blocker} is {:?}: it waits for the owner, so waiting for it would never end",
            other.state
        )
    })
}

/// The tasks of `waits` that have not landed.
fn not_landed(w: &World, waits: &[u64]) -> Vec<u64> {
    waits
        .iter()
        .copied()
        .filter(|b| w.tasks.get(&TaskId(*b)).map(|t| t.state) != Some(State::Landed))
        .collect()
}

fn names(tasks: &[u64]) -> String {
    let l: Vec<String> = tasks.iter().map(|t| format!("#{t}")).collect();
    l.join(", ")
}

/// The owner picked an option of an agent's card that names tasks to wait for. `None` when they
/// have all landed, so the answer goes through now.
#[allow(clippy::too_many_arguments)]
pub(crate) fn hold(
    d: &Daemon,
    w: &World,
    task: TaskId,
    decision: u64,
    option: usize,
    hash: &str,
    who: &str,
    context: Option<&str>,
    waits: &[u64],
) -> Result<Option<String>, Refusal> {
    let open = not_landed(w, waits);
    let Some(&first) = open.first() else {
        return Ok(None);
    };
    if let Some(why) = open
        .iter()
        .find_map(|b| blocker_problem(w, Some(task.0), *b))
    {
        return Err((409, why));
    }
    d.store
        .set_deferred_answer(&DeferredRow {
            task: task.0,
            blocker: first,
            option,
            hash: hash.to_string(),
            diagnosis: decision,
            who: who.to_string(),
            // With the note about owner steps it must still be a context an answer may carry.
            context: context
                .unwrap_or_default()
                .chars()
                .take(attention::CONTEXT_MAX)
                .collect(),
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
        &format!("option {} after {}", option + 1, names(&open)),
        "",
    );
    d.poke();
    Ok(Some(format!(
        "waits for {} to land; then option {} is delivered",
        names(&open),
        option + 1
    )))
}

/// An answered card whose wait is on: what the owner picked and what it waits for. The task
/// does not need the owner until the wait ends or is delivered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wait {
    /// The picked option's index on the card.
    pub option: usize,
    /// The tasks that have not landed.
    pub tasks: Vec<u64>,
    /// When the owner picked it.
    pub at_ms: u64,
}

impl Wait {
    /// "answered: option 1, waits for #4554 to land".
    pub fn text(&self) -> String {
        format!(
            "answered: option {}, waits for {} to land",
            self.option + 1,
            names(&self.tasks)
        )
    }

    /// The card's own line: "Option 1 chosen, waits for #4554 to land".
    pub fn chosen_text(&self) -> String {
        format!(
            "Option {} chosen, waits for {} to land",
            self.option + 1,
            names(&self.tasks)
        )
    }
}

/// Every answered card that waits, by task: the one rule for "the owner has answered". The rows
/// are read once, so a view pass makes one call for all its tasks.
pub type Waits = std::collections::BTreeMap<u64, Wait>;

pub fn waits(d: &Daemon, w: &World) -> Waits {
    d.store
        .deferred_answers()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| {
            let t = w.tasks.get(&TaskId(row.task))?;
            wait_of(d, w, t, &row).map(|x| (row.task, x))
        })
        .collect()
}

/// The wait of `row`, while the card it answered is still the task's and something is open.
fn wait_of(d: &Daemon, w: &World, t: &Task, row: &DeferredRow) -> Option<Wait> {
    if row.status != WAITING {
        return None;
    }
    let (card, hash) = match t.state {
        State::NeedsAttention => attention::card_of(d, t)?,
        // A failed task's diagnosis card, answered with `--after`.
        State::Failed => crate::diagnose::pending_card(d, t)
            .as_ref()
            .and_then(crate::diagnose::row_card)?,
        _ => return None,
    };
    if hash != row.hash {
        return None;
    }
    let waits = match t.state {
        State::Failed => vec![row.blocker],
        _ => card.options.get(row.option)?.wait_for.clone(),
    };
    // All landed: the pass is about to deliver the answer.
    let open = not_landed(w, &waits);
    (!open.is_empty()).then_some(Wait {
        option: row.option,
        tasks: open,
        at_ms: row.at_ms,
    })
}

/// The wait of one task's answered card. For many tasks use [`waits`].
pub fn card_wait(d: &Daemon, t: &Task) -> Option<Wait> {
    if !matches!(t.state, State::NeedsAttention | State::Failed) {
        return None;
    }
    let row = row_of(d, t.id.0)?;
    let w = d.world().ok()?;
    wait_of(d, &w, t, &row)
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
    if let Some(why) = blocker_problem(&w, Some(task.0), blocker) {
        return Err((400, why));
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
        // A failed task's diagnosis card, or an agent's question still the one that was answered.
        let card = match t.state {
            State::Failed => crate::diagnose::pending_card(d, t)
                .as_ref()
                .and_then(crate::diagnose::row_card),
            State::NeedsAttention if t.decision.is_some_and(|x| x.0 == row.diagnosis) => {
                attention::card_of(d, t)
            }
            _ => {
                let _ = d.store.clear_deferred_answer(row.task);
                continue;
            }
        };
        if row.status != WAITING {
            continue;
        }
        let Some((card, _)) = card.filter(|(_, h)| *h == row.hash) else {
            end(
                d,
                &row,
                "the card was replaced or settled since you picked an option, so nothing was applied",
            );
            continue;
        };
        let waits = match card.options.get(row.option) {
            Some(o) if t.state == State::NeedsAttention => o.wait_for.clone(),
            _ => vec![row.blocker],
        };
        let lost = waits.iter().find(|b| {
            matches!(
                w.tasks.get(&TaskId(**b)).map(|t| t.state),
                Some(State::Canceled | State::Deferred | State::Failed) | None
            )
        });
        if let Some(b) = lost {
            end(
                d,
                &row,
                &format!("#{b} will not land (it is canceled, deferred, failed or gone)"),
            );
            continue;
        }
        if !not_landed(&w, &waits).is_empty() {
            continue;
        }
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
        // An agent's option may name more than one.
        let all = v["options"][r.option]["wait_for"].clone();
        if all.is_array() {
            v["waiting"]["tasks"] = all;
        }
    }
}
