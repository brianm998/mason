// SPDX-License-Identifier: GPL-3.0-or-later

//! A question is asked once per project (#5060).
//!
//! **Joins.** A task that asks what another open card of its project already asks joins that card:
//! it raises no alert and gets no triage session, the card lists it, and the one answer goes to
//! every task on it. A join holds only while both cards are the ones that were matched.
//!
//! **Facts.** What the owner answered with a path, a location, a tool version or "there is no X"
//! (or anything ticked "remember") is kept for the project. Prompts carry the facts, and a later
//! question a fact answers is answered from it.
//!
//! An answer from a fact goes through [`crate::attention::answer_from_fact`], which holds it to
//! the same guard as triage's: never skipping tests, landing now, gates, trust, releases or
//! credentials.

use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::card::{self, Card};
use mason_core::*;
use mason_store::{FactRow, JoinRow};
use std::sync::{Arc, Mutex, MutexGuard};

/// The most facts a prompt carries, and triage reads.
pub const FACTS_IN_PROMPT: usize = 20;
const TEXT_MAX: usize = 500;
const QUESTION_MAX: usize = 160;
/// The longest owner's context that is judged for a durable answer.
const SHORT_CONTEXT: usize = 200;

/// Held from looking for an open match until the new question is recorded, so that two tasks
/// asking at once do not each raise their own card.
pub fn gate() -> MutexGuard<'static, ()> {
    static GATE: Mutex<()> = Mutex::new(());
    GATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether this card is about one task alone: its answer is never shared and never remembered.
fn own_to_task(d: &Daemon, task: TaskId, card: &Card, hash: &str) -> bool {
    [
        "weakening",
        "reasked",
        crate::reviewcap::KEY,
        crate::task_budget::KEY,
    ]
    .contains(&card.key.as_str())
        || matches!(d.store.explore_close(task.0), Ok(Some(_)))
        || crate::agentrun::offered(d, task.0, hash).is_some()
}

/// The words of a question, lower case: how two asks are compared.
fn norm(ask: &str) -> String {
    ask.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn labels(card: &Card) -> Vec<String> {
    let mut l: Vec<String> = card
        .options
        .iter()
        // MASON adds this one to a card whose task moved; the agent did not offer it.
        .filter(|o| !crate::movedcard::is_look_again(o))
        .map(|o| norm(&o.label))
        .collect();
    l.sort();
    l
}

/// The same question: the same non-empty key, or the same ask with the same options.
fn same(a: &Card, b: &Card) -> bool {
    (!a.key.is_empty() && a.key == b.key)
        || (norm(&a.ask) == norm(&b.ask) && labels(a) == labels(b))
}

/// The open question of `task`, with its hash.
fn open_card(d: &Daemon, task: u64) -> Option<(Card, String)> {
    let w = d.world().ok()?;
    let t = w.tasks.get(&TaskId(task))?;
    (t.state == State::NeedsAttention)
        .then(|| crate::attention::card_of(d, t))
        .flatten()
}

/// The joins that still hold: both tasks still wait on the cards that were matched.
pub fn joins(d: &Daemon) -> Vec<JoinRow> {
    let mut rows = d.store.question_joins().unwrap_or_default();
    rows.retain(|r| {
        open_card(d, r.task).is_some_and(|(_, h)| h == r.hash)
            && open_card(d, r.primary).is_some_and(|(_, h)| h == r.primary_hash)
    });
    rows
}

/// The task whose card `task` joined, if the join holds.
pub fn primary_of(d: &Daemon, task: TaskId) -> Option<TaskId> {
    joins(d)
        .iter()
        .find(|r| r.task == task.0)
        .map(|r| TaskId(r.primary))
}

/// The open questions of `task`'s project that `card` could join: not its own, not themselves
/// joined, and not answered and waiting.
pub fn candidates(d: &Daemon, task: TaskId) -> Vec<(TaskId, Card, String)> {
    let Ok(w) = d.world() else { return vec![] };
    let Some(project) = w.tasks.get(&task).map(|t| t.project) else {
        return vec![];
    };
    let open: Vec<TaskId> = w
        .tasks
        .values()
        .filter(|t| t.id != task && t.project == project && t.state == State::NeedsAttention)
        .map(|t| t.id)
        .collect();
    drop(w);
    let joined: Vec<u64> = joins(d).iter().map(|r| r.task).collect();
    open.into_iter()
        .filter(|t| !joined.contains(&t.0) && !crate::deferred::waiting(d, t.0))
        .filter_map(|t| open_card(d, t.0).map(|(c, h)| (t, c, h)))
        .filter(|(t, c, h)| !own_to_task(d, *t, c, h))
        .collect()
}

/// Whether an open card of another task of the project already asks what `card` asks.
pub fn asked_already(d: &Daemon, task: TaskId, card: &Card) -> bool {
    candidates(d, task).iter().any(|(_, c, _)| same(card, c))
}

/// `task` is about to ask `card`: join it to the open card that asks the same, if there is one.
/// Called with [`gate`] held and before the question is recorded.
pub fn join_open(d: &Daemon, task: TaskId, card: &Card) -> Option<TaskId> {
    let _ = d.store.clear_question_join(task.0);
    let hash = card::hash(&card.to_text());
    if own_to_task(d, task, card, &hash) {
        return None;
    }
    let (primary, _, primary_hash) = candidates(d, task)
        .into_iter()
        .find(|(_, c, _)| same(card, c))?;
    link(d, task, &hash, primary, &primary_hash);
    Some(primary)
}

fn link(d: &Daemon, task: TaskId, hash: &str, primary: TaskId, primary_hash: &str) {
    let row = JoinRow {
        task: task.0,
        hash: hash.into(),
        primary: primary.0,
        primary_hash: primary_hash.into(),
    };
    if let Err(e) = d.store.put_question_join(&row, now_ms()) {
        tracing::warn!(task = task.0, "the question was not joined: {e}");
    }
}

/// Triage judged `task`'s open question the same as `primary`'s. Joined only if both are open,
/// may be shared and offer the same options.
pub fn join_judged(d: &Daemon, task: TaskId, hash: &str, primary: TaskId) -> bool {
    let _gate = gate();
    let Some((card, now)) = open_card(d, task.0) else {
        return false;
    };
    // A task that others have joined stays the card they joined.
    if now != hash
        || own_to_task(d, task, &card, hash)
        || joins(d).iter().any(|r| r.primary == task.0)
    {
        return false;
    }
    let Some((_, _, primary_hash)) = candidates(d, task)
        .into_iter()
        .find(|(t, c, _)| *t == primary && labels(c) == labels(&card))
    else {
        return false;
    };
    link(d, task, hash, primary, &primary_hash);
    true
}

/// The joins on `primary`'s card of hash `hash`, as stored: read once the card is answered,
/// when they no longer hold.
pub fn joined_on(d: &Daemon, primary: TaskId, hash: &str) -> Vec<JoinRow> {
    let mut rows = d.store.question_joins().unwrap_or_default();
    rows.retain(|r| r.primary == primary.0 && r.primary_hash == hash);
    rows
}

/// `answer` to `from`, in the numbers and labels of `to`: options are matched by label, as two
/// cards may list them in another order.
pub fn translate(from: &Card, to: &Card, answer: &str) -> String {
    let a = answer.trim();
    let numbered = !a.is_empty()
        && a.chars()
            .all(|c| c.is_ascii_digit() || c == ',' || c.is_whitespace());
    if from.multi_select && to.multi_select && numbered {
        let picked = from.pick_many(a).unwrap_or_default();
        let numbers: Vec<String> = picked
            .iter()
            .filter_map(|o| {
                let l = norm(&o.label);
                to.options.iter().position(|x| norm(&x.label) == l)
            })
            .map(|i| (i + 1).to_string())
            .collect();
        if !picked.is_empty() && numbers.len() == picked.len() {
            return numbers.join(",");
        }
        let said: Vec<&str> = picked.iter().map(|o| o.label.as_str()).collect();
        return said.join("; ");
    }
    match from.pick(a) {
        Some(o) => {
            let l = norm(&o.label);
            match to.options.iter().position(|x| norm(&x.label) == l) {
                Some(i) => (i + 1).to_string(),
                None => o.label.clone(),
            }
        }
        None => a.to_string(),
    }
}

/// Add who shares the card to what the owner sees of it. The card's hash does not change.
pub fn overlay(d: &Daemon, task: TaskId, v: &mut serde_json::Value) {
    let rows = joins(d);
    let line = if let Some(r) = rows.iter().find(|r| r.task == task.0) {
        v["joined_to"] = serde_json::json!(r.primary);
        format!(
            "The same question as on #{}: answering there answers this one.",
            r.primary
        )
    } else {
        let others: Vec<u64> = rows
            .iter()
            .filter(|r| r.primary == task.0)
            .map(|r| r.task)
            .collect();
        if others.is_empty() {
            return;
        }
        let mut all = vec![task.0];
        all.extend(&others);
        v["tasks"] = serde_json::json!(all);
        format!(
            "Also asked by {}: one answer goes to all of them.",
            numbers(&others)
        )
    };
    if let Some(e) = v["evidence"].as_array_mut() {
        e.insert(0, serde_json::json!(line));
    }
}

/// `#1, #2`.
pub fn numbers(tasks: &[u64]) -> String {
    tasks
        .iter()
        .map(|t| format!("#{t}"))
        .collect::<Vec<_>>()
        .join(", ")
}

// ---- facts -----------------------------------------------------------------

fn one_line(text: &str, max: usize) -> String {
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    t.chars().take(max).collect()
}

/// A path, a location, a tool version, or "this machine has no X": remembered without asking.
pub fn is_durable(text: &str) -> bool {
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || "\"'`()[]{}<>,;".contains(c))
        .map(|w| w.trim_end_matches(['.', ':', '!', '?']))
        .filter(|w| !w.is_empty())
        .collect();
    let path = words.iter().any(|w| {
        w.contains("://")
            || ((w.starts_with('/') || w.starts_with("~/"))
                && w.chars().filter(|c| c.is_alphanumeric()).count() > 1)
    });
    let version = words.windows(2).any(|p| {
        let number = p[1].trim_start_matches('v');
        let dotted = number.contains('.')
            && number
                .split('.')
                .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        // "Xcode 27.3" and "version 1.2", not "wait 2.5 hours".
        dotted && (p[0].starts_with(char::is_uppercase) || p[0] == "version")
    });
    let lower = text.to_lowercase();
    let absent = [
        " has no ",
        " have no ",
        "there is no ",
        "there's no ",
        " is not installed",
    ]
    .iter()
    .any(|p| lower.contains(p));
    path || version || absent
}

/// Keep the owner's answer to `card` as a fact of the task's project: when it is durable, or
/// the owner asked for it (`remember`). At most one fact per answer, and none about a question
/// or an answer the guard refuses. Returns the fact's id.
#[allow(clippy::too_many_arguments)]
pub fn capture(
    d: &Daemon,
    task: TaskId,
    card: &Card,
    hash: &str,
    answer: &str,
    context: Option<&str>,
    who: &str,
    remember: bool,
) -> Option<u64> {
    if own_to_task(d, task, card, hash) || crate::movedcard::looked_again(answer) {
        return None;
    }
    // The picked label, or the owner's own words.
    let many = card
        .pick_many(answer.trim())
        .ok()
        .filter(|_| card.multi_select);
    let answer = match (many, card.pick(answer)) {
        (Some(p), _) => p
            .iter()
            .map(|o| o.label.as_str())
            .collect::<Vec<_>>()
            .join("; "),
        (None, Some(o)) => o.label.clone(),
        (None, None) => answer.trim().trim_start_matches("Other: ").to_string(),
    };
    let context = context.map(str::trim).filter(|c| !c.is_empty());
    let text = match context {
        Some(c) => format!("{answer}. {c}"),
        None => answer.clone(),
    };
    // A long context is a pasted log or report: a path somewhere in it is not what was answered.
    let durable = is_durable(&answer)
        || context.is_some_and(|c| c.chars().count() <= SHORT_CONTEXT && is_durable(c));
    if answer.is_empty() || !(remember || durable) {
        return None;
    }
    if crate::triageguard::question_refusal(card, true).is_some()
        || crate::triageguard::answer_refusal(&text).is_some()
    {
        return None;
    }
    let project = project_name(d, task)?;
    let row = FactRow {
        project,
        text: one_line(&text, TEXT_MAX),
        answer: one_line(&answer, TEXT_MAX),
        question: one_line(&card.ask, QUESTION_MAX),
        qkey: card.key.clone(),
        who: who.into(),
        at_ms: now_ms(),
        ..Default::default()
    };
    d.store.add_fact(&row).ok()
}

fn project_name(d: &Daemon, task: TaskId) -> Option<String> {
    let pid = d.world().ok()?.tasks.get(&task)?.project;
    d.project(pid).map(|p| p.id.clone())
}

/// A project's newest facts, as prompts and triage see them.
pub fn facts(d: &Daemon, project: &str) -> Vec<FactRow> {
    let mut rows = d.store.facts(project).unwrap_or_default();
    rows.truncate(FACTS_IN_PROMPT);
    rows
}

/// The prompt section for a project's facts, if it has any.
pub fn block(d: &Daemon, project: &str) -> Option<String> {
    let rows = facts(d, project);
    if rows.is_empty() {
        return None;
    }
    let mut s = String::from(
        "=== Project facts ===\nThe owner said these about this project when asked on earlier tasks, newest first. Use them instead of asking again; if one is wrong, say so.\n",
    );
    for f in &rows {
        s.push_str(&format!("- {} (asked: {})\n", f.text, f.question));
    }
    s.push_str("=== end of project facts ===");
    Some(s)
}

/// Whether `fact` can answer `card` as it stands: with no options any answer does, otherwise it
/// has to name one.
fn answers(fact: &FactRow, card: &Card) -> bool {
    card.options.is_empty() || card.pick(&fact.answer).is_some()
}

/// A fact answers a task once for a question: asked again, the agent did not get what it
/// needed from it, and the owner is the one to ask.
fn fact_was_given(d: &Daemon, task: TaskId, card: &Card) -> bool {
    let Ok(w) = d.world() else { return true };
    w.decisions.values().filter(|x| x.task == task).any(|x| {
        x.answer
            .as_deref()
            .is_some_and(|a| a.contains(crate::attention::FACT_NOTE))
            && serde_json::from_str(&x.question)
                .ok()
                .and_then(|v| Card::from_json(&v))
                .is_some_and(|c| same(&c, card))
    })
}

/// The fact that answers `card`, asked by `task`: about the same key or the same ask, on a
/// question the guard lets something other than the owner answer.
pub fn fact_for(d: &Daemon, task: TaskId, card: &Card) -> Option<FactRow> {
    if own_to_task(d, task, card, &card::hash(&card.to_text()))
        || crate::triageguard::question_refusal(card, true).is_some()
        || fact_was_given(d, task, card)
    {
        return None;
    }
    let project = project_name(d, task)?;
    let ask = norm(&one_line(&card.ask, QUESTION_MAX));
    d.store.facts(&project).ok()?.into_iter().find(|f| {
        ((!card.key.is_empty() && f.qkey == card.key) || norm(&f.question) == ask)
            && answers(f, card)
            && crate::triageguard::answer_refusal(&f.answer).is_none()
    })
}

/// Answer `task`'s recorded question from `fact`. False when it was not applied: the question
/// stays the owner's.
pub fn answer_with_fact(d: &Arc<Daemon>, task: TaskId, fact: &FactRow) -> bool {
    let Some((_, hash)) = open_card(d, task.0) else {
        return false;
    };
    match crate::attention::answer_from_fact(d, task, &fact.answer, &hash, fact.id) {
        Ok(_) => true,
        Err((_, why)) => {
            tracing::info!(task = task.0, fact = fact.id, "fact not applied: {why}");
            false
        }
    }
}
