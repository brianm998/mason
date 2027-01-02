// SPDX-License-Identifier: GPL-3.0-or-later

//! Human attention and overrides (Part 10): decision cards and their answers,
//! pauses, the record of every intervention, alerts tied to live conditions,
//! and the "interventions per landed task" metric.

use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::card::{self, Card};
use mason_core::*;
use mason_store::{PauseRow, StoreError};
use serde_json::{json, Value};
use std::sync::Arc;

/// An HTTP-shaped error: a status and what to tell the caller.
pub type Refusal = (u16, String);

/// Only the owner's identity counts as an answer.
pub fn is_owner(d: &Daemon, who: &str) -> bool {
    let who = who.trim();
    !who.is_empty() && d.cfg.owner_names.iter().any(|n| n == who)
}

/// Record one thing a person did to the pipeline. These are what the
/// "interventions per landed task" metric counts. Giving a reason is
/// optional: asking for one adds friction exactly when someone is in a hurry.
pub fn intervene(
    d: &Daemon,
    kind: &str,
    task: Option<TaskId>,
    who: &str,
    detail: &str,
    reason: &str,
) {
    let project = task
        .and_then(|t| {
            d.world()
                .ok()
                .and_then(|w| w.tasks.get(&t).map(|x| x.project))
        })
        .and_then(|p| d.project(p).map(|p| p.id.clone()))
        .unwrap_or_default();
    let _ = d.store.record_intervention(
        kind,
        task.map(|t| t.0),
        &project,
        who,
        detail,
        reason,
        now_ms(),
    );
}

/// The card a task is waiting on, with its hash. A failed task holds its pending
/// diagnosis' card, if it has one. Older logs stored the bare question; it is
/// shown as a card with no options.
pub fn card_of(d: &Daemon, t: &Task) -> Option<(Card, String)> {
    if matches!(t.state, State::Failed | State::Landing) {
        return crate::diagnose::pending_card(d, t).and_then(|r| crate::diagnose::row_card(&r));
    }
    // A slowdown's card hangs on the finding's proposal (task 2270).
    if t.state == State::Proposed {
        if let Some(c) =
            crate::diagnose::pending_card(d, t).and_then(|r| crate::diagnose::row_card(&r))
        {
            return Some(c);
        }
    }
    let w = d.world().ok()?;
    let id = t.decision?;
    let text = &w.decisions.get(&id)?.question;
    let mut card = serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| Card::from_json(&v))
        .unwrap_or(Card {
            ask: text.clone(),
            why: String::new(),
            options: vec![],
            evidence: vec![],
            links: vec![],
            key: String::new(),
            origin: card::Origin::Agent,
            problems: vec![],
            multi_select: false,
        });
    let hash = card::hash(text);
    if t.state == State::NeedsAttention {
        crate::movedcard::mark(d, t, &hash, &mut card);
    }
    Some((card, hash))
}

/// What the owner sees of a task's open question.
pub fn card_json_for(d: &Daemon, task: TaskId, card: &Card, hash: &str) -> Value {
    let mut v = card_json(card, hash);
    crate::ownersteps::overlay(d, task, hash, &mut v);
    crate::deferred::overlay(d, task, hash, &mut v);
    crate::questiononce::overlay(d, task, &mut v);
    crate::errand::overlay(d, task, &card.ask, &mut v);
    v
}

/// What the owner sees of a card, without any revised steps.
pub fn card_json(card: &Card, hash: &str) -> Value {
    let mut v = card.to_json();
    v["hash"] = json!(hash);
    // The monitor always adds "Other" with a text box.
    v["other"] = json!(true);
    v
}

/// The most characters an answer's context may have: room for a pasted command output or crash
/// report, and still inside the [`DECISIONS_PROMPT_MAX`] a prompt includes.
pub const CONTEXT_MAX: usize = 20_000;

/// `text` followed by the owner's context, labelled as the owner's words.
pub fn with_context(text: &str, context: Option<&str>) -> String {
    match context.map(str::trim).filter(|c| !c.is_empty()) {
        None => text.to_string(),
        Some(c) if text.trim().is_empty() => format!("Owner's context: {c}"),
        Some(c) => format!("{text}\nOwner's context: {c}"),
    }
}

/// [`answer_with`] without context.
pub fn answer(
    d: &Arc<Daemon>,
    task: TaskId,
    answer: &str,
    hash: &str,
    who: &str,
) -> Result<String, Refusal> {
    answer_with(d, task, answer, hash, who, None)
}

/// Answer a task's open question, or the diagnosis card a failed task holds.
/// `hash` is the hash of the card the answerer was looking at: a late tap on a
/// stale card is refused. `answer` is an option number, an option's label, or
/// free text (the "Other" box). `context` is the owner's added words: it is
/// stored with the answer and shown to the next agent, never read for an option.
pub fn answer_with(
    d: &Arc<Daemon>,
    task: TaskId,
    answer: &str,
    hash: &str,
    who: &str,
    context: Option<&str>,
) -> Result<String, Refusal> {
    answer_by(d, task, answer, hash, who, context, None, Actor::Owner)
}

/// [`answer_with`] that also says what the owner did with the picked option's owner steps
/// (task 1622): `steps_run` is `{version, session?, steps: [{status, note?}]}`, where a status is
/// `done`, `skipped`, `changed` or `pending` (not ticked). The note for the waiting agent lists them.
pub fn answer_with_steps(
    d: &Arc<Daemon>,
    task: TaskId,
    answer: &str,
    hash: &str,
    who: &str,
    context: Option<&str>,
    steps_run: Option<&Value>,
) -> Result<String, Refusal> {
    answer_by(d, task, answer, hash, who, context, steps_run, Actor::Owner)
}

/// Who is answering. Only the owner's identity answers as the owner; triage (task 1271) is an
/// automated reader that answers where [`crate::triageguard`] allows, and says so in what it
/// leaves behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Actor {
    Owner,
    Triage,
    /// The clock: a low-risk card whose window passed takes its recommended option
    /// ([`crate::owner_wait`], task 2098).
    Expiry,
    /// A stored project fact answers a question it answered before ([`crate::questiononce`]).
    Fact,
    /// The errand session did what the question asked of the owner ([`crate::errand`]).
    Errand,
}

/// What the next agent is told about an answer the clock gave.
pub const EXPIRY_NOTE: &str =
    "(Nobody answered within the window, so the recommended option was taken. The owner has not seen this.)";

/// The recommended option of a low-risk card whose window passed. Everything an owner's answer
/// must satisfy holds, except that the answerer is not the owner: [`crate::owner_wait::takeable`]
/// must allow the card, and only a numbered option is taken.
pub fn answer_as_expiry(
    d: &Arc<Daemon>,
    task: TaskId,
    answer: &str,
    hash: &str,
) -> Result<String, Refusal> {
    answer_by(d, task, answer, hash, "expiry", None, None, Actor::Expiry)
}

/// The name triage answers under.
pub const TRIAGE: &str = "triage";

/// What the next agent is told about a triage answer, after the answer.
pub const TRIAGE_NOTE: &str =
    "(Answered by triage, an automated reader of the task and the code. The owner has not seen this.)";

/// Triage's answer to a task's open question or failure card. Everything an owner's answer must
/// satisfy holds, except that the answerer is not the owner's identity; in its place
/// [`crate::triageguard`] must allow the question and the answer, and a failure card is answered
/// only by picking an option (never in free words).
pub fn answer_as_triage(
    d: &Arc<Daemon>,
    task: TaskId,
    answer: &str,
    hash: &str,
) -> Result<String, Refusal> {
    answer_by(d, task, answer, hash, TRIAGE, None, None, Actor::Triage)
}

/// What the next agent is told about an answer taken from a project fact.
pub const FACT_NOTE: &str =
    "(Answered from a project fact the owner gave earlier, not asked again. If it is wrong, say so.)";

/// An answer from project fact `fact` to a task's open question. It is held to what triage's
/// answer is held to: [`crate::triageguard`] must allow the question and the answer.
pub fn answer_from_fact(
    d: &Arc<Daemon>,
    task: TaskId,
    answer: &str,
    hash: &str,
    fact: u64,
) -> Result<String, Refusal> {
    let who = format!("project fact #{fact}");
    answer_by(d, task, answer, hash, &who, None, None, Actor::Fact)
}

/// The name an errand answers under.
pub const ERRAND: &str = "errand";

/// What the next agent is told about an errand's answer, after the answer.
pub const ERRAND_NOTE: &str =
    "(Answered by the pipeline's errand session, not by the owner. The owner has not seen this.)";

/// Whether an errand may give `said` as the answer to `card`: what triage's answer in words is
/// held to.
pub fn errand_may_answer(card: &Card, said: &str) -> Result<(), String> {
    triage_may_answer(card, said, None, None).map_err(|(_, why)| why)
}

/// An errand's answer to an agent's question. `said` is the session's own words, held to
/// [`errand_may_answer`]; `ran` is MASON's record of what was run, appended as it is.
pub fn answer_as_errand(
    d: &Arc<Daemon>,
    task: TaskId,
    said: &str,
    ran: &str,
    hash: &str,
) -> Result<String, Refusal> {
    answer_by(d, task, said, hash, ERRAND, Some(ran), None, Actor::Errand)
}

/// Is this option label (after `Choose:`) the waiver? `Waive` alone, or `Waive` followed by a
/// non-letter (`Waive: why`, `Waive - why`, `Waive (why)`), any case. "Do not waive" never is.
pub fn is_waive_label(label: &str) -> bool {
    let l = label.trim();
    let l = l.strip_prefix("Choose:").unwrap_or(l).trim();
    match l.get(..5) {
        Some(h) if h.eq_ignore_ascii_case("waive") => {
            !l[5..].chars().next().is_some_and(char::is_alphabetic)
        }
        _ => false,
    }
}

/// Does the owner's pick on a `weakening` card waive? Either the strict [`is_waive_label`], or a
/// label that uses "waive" as a word that is not negated ("Yes, waive all: ..."). "No, do not
/// waive", "Don't waive", "Never waive" stay no. The agent's wording of the option no longer
/// decides it.
pub fn is_weakening_waive_pick(label: &str) -> bool {
    if is_waive_label(label) {
        return true;
    }
    let l = label.trim();
    let l = l.strip_prefix("Choose:").unwrap_or(l).trim().to_lowercase();
    let l = l.replace('\u{2019}', "'");
    let words: Vec<&str> = l
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .collect();
    let negated = |w: &str| {
        matches!(
            w,
            "no" | "not" | "never" | "dont" | "don't" | "cannot" | "won't"
        )
    };
    if words.first().is_some_and(|w| negated(w)) {
        return false;
    }
    words
        .iter()
        .enumerate()
        .any(|(i, w)| *w == "waive" && !(i > 0 && negated(words[i - 1])))
        && !words.iter().any(|w| negated(w))
}

/// The note left when an owner answer on a `weakening` card recorded no waiver.
pub fn not_a_waiver_text(task: TaskId, picked: Option<&str>) -> String {
    match picked {
        Some(l) => format!(
            "your answer on #{} was not taken as a waiver: the option \"{}\" does not read as a waive. Nothing was waived.",
            task.0,
            l.trim()
        ),
        None => format!(
            "your answer on #{} was not taken as a waiver: it picks no option on the weakening card. Nothing was waived.",
            task.0
        ),
    }
}

/// The owner picked "Waive" and no waiver could be recorded: tell the owner, on the task and in
/// the alerts, instead of leaving it in stderr.
fn waiver_failed(d: &Arc<Daemon>, task: TaskId, code: u16, why: &str) {
    let text = format!(
        "your Waive on task #{} was not recorded ({code}): {why}",
        task.0
    );
    crate::ownernotes::append_as(
        &d.task_dir(task),
        now_ms(),
        crate::ownernotes::NOTE_STEP,
        &text,
        "system",
        "daemon",
    );
    let pid = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&task).map(|t| t.project));
    if let Some(pid) = pid {
        d.landing().raise(
            pid,
            &format!("weakening-waiver-{}", task.0),
            "weakening",
            &text,
        );
    }
    intervene(
        d,
        "weakening_waiver_failed",
        Some(task),
        "daemon",
        &text,
        "",
    );
    d.poke();
}

#[allow(clippy::too_many_arguments)]
fn answer_by(
    d: &Arc<Daemon>,
    task: TaskId,
    answer: &str,
    hash: &str,
    who: &str,
    context: Option<&str>,
    steps_run: Option<&Value>,
    actor: Actor,
) -> Result<String, Refusal> {
    // The card's key and picked label, read before the answer settles it.
    // (is a weakening card, picked label, waives)
    let (weak, picked, waive) = if actor == Actor::Owner {
        let w = d.world().ok();
        w.as_ref()
            .and_then(|w| w.tasks.get(&task))
            .and_then(|t| card_of(d, t))
            .filter(|(c, _)| c.key == "weakening")
            .map(|(c, _)| {
                let l = c.pick(answer).map(|o| o.label.clone());
                if c.pick(answer).is_some_and(crate::movedcard::is_look_again) {
                    return (false, None, false);
                }
                let waives = l.as_deref().is_some_and(is_weakening_waive_pick);
                (true, l, waives)
            })
            .unwrap_or((false, None, false))
    } else {
        (false, None, false)
    };
    // The card as it was answered, for the tasks that joined it and for the project's facts.
    let asked = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&task).cloned())
        .filter(|t| t.state == State::NeedsAttention)
        .and_then(|t| card_of(d, &t));
    let r = match answer_inner(d, task, answer, hash, who, context, steps_run, actor) {
        // Nothing is settled yet: the answer is delivered when the tasks it waits for land.
        Ok(Answer::Held(text)) => return Ok(text),
        Ok(Answer::Given(text)) => Ok(text),
        Err(e) => Err(e),
    };
    if r.is_ok() && weak && !waive {
        crate::ownernotes::append_as(
            &d.task_dir(task),
            now_ms(),
            crate::ownernotes::NOTE_STEP,
            &not_a_waiver_text(task, picked.as_deref()),
            "system",
            "daemon",
        );
    }
    if r.is_ok() && waive {
        // The owner's "Waive" on a weakening card is the waiver for the diff as it stands.
        if let Err((code, why)) = crate::selfguard::waive_weakening(d, task, who) {
            eprintln!(
                "weakening waiver for #{} not recorded ({code}): {why}",
                task.0
            );
            waiver_failed(d, task, code, &why);
        }
    }
    if r.is_ok() && actor == Actor::Owner {
        // A new owner answer replaces a deferred one (#2518).
        crate::deferred::clear(d, task.0);
    }
    if r.is_ok() {
        // The question is settled: a chat about its steps has nothing left to advise on.
        crate::ownersteps::end_for_task(d, task);
    }
    if let (true, Some((card, asked_hash))) = (r.is_ok(), &asked) {
        if actor == Actor::Owner {
            crate::questiononce::capture(d, task, card, asked_hash, answer, context, who, false);
        }
        answer_joined(d, task, card, asked_hash, answer, who, context, actor);
    }
    r
}

/// One answer goes to every task that joined the card (#5060): each is answered as itself, with
/// its own card's hash, and by the same answerer.
#[allow(clippy::too_many_arguments)]
fn answer_joined(
    d: &Arc<Daemon>,
    primary: TaskId,
    card: &Card,
    hash: &str,
    answer: &str,
    who: &str,
    context: Option<&str>,
    actor: Actor,
) {
    for join in crate::questiononce::joined_on(d, primary, hash) {
        let _ = d.store.clear_question_join(join.task);
        let task = TaskId(join.task);
        let theirs = d
            .world()
            .ok()
            .and_then(|w| w.tasks.get(&task).cloned())
            .and_then(|t| card_of(d, &t))
            .filter(|(_, h)| *h == join.hash);
        // Answered by itself, or asking something else by now.
        let Some((theirs, theirs_hash)) = theirs else {
            continue;
        };
        let said = crate::questiononce::translate(card, &theirs, answer);
        if let Err((_, why)) = answer_by(d, task, &said, &theirs_hash, who, context, None, actor) {
            crate::ownernotes::append_as(
                &d.task_dir(task),
                now_ms(),
                crate::ownernotes::NOTE_STEP,
                &format!(
                    "the answer on #{} did not reach this task: {why}",
                    primary.0
                ),
                "system",
                "daemon",
            );
        }
    }
}

/// What [`answer_inner`] did with an answer.
enum Answer {
    Given(String),
    /// The picked option waits for another task (task 4302): stored, not delivered.
    Held(String),
}

#[allow(clippy::too_many_arguments)]
fn answer_inner(
    d: &Arc<Daemon>,
    task: TaskId,
    answer: &str,
    hash: &str,
    who: &str,
    context: Option<&str>,
    steps_run: Option<&Value>,
    actor: Actor,
) -> Result<Answer, Refusal> {
    // Held until a diagnosis' status is written: two answers cannot both act.
    let _gate = crate::diagnose::decide_gate();
    let w = d.world().map_err(|e| (500, e.to_string()))?;
    let t = w
        .tasks
        .get(&task)
        .ok_or((404, format!("no task #{}", task.0)))?;
    // Read once: the diagnosis whose card is checked is the one carried out.
    let diagnosis = crate::diagnose::pending_card(d, t);
    let open = match t.state {
        State::Failed | State::Landing | State::Proposed => {
            diagnosis.as_ref().and_then(crate::diagnose::row_card)
        }
        State::NeedsAttention => card_of(d, t),
        _ => None,
    };
    let Some((card, current)) = open else {
        return Err((409, format!("task #{} has no open question", task.0)));
    };
    if actor == Actor::Owner && !is_owner(d, who) {
        intervene(
            d,
            "refused_answer",
            Some(task),
            who,
            "not the owner's identity",
            "",
        );
        return Err((
            403,
            format!("{who:?} is not the owner's identity; only the owner's answer counts"),
        ));
    }
    if actor != Actor::Owner && crate::deferred::waiting(d, task.0) {
        return Err((
            403,
            "the owner's deferred answer waits for another task; neither triage nor the clock answers this card".into(),
        ));
    }
    if hash != current {
        return Err((
            409,
            "stale: that card has changed since you looked (it was answered, replaced or asked again). Look at the current one.".into(),
        ));
    }
    let context = context.map(str::trim).filter(|c| !c.is_empty());
    if context.is_some_and(|c| c.chars().count() > CONTEXT_MAX) {
        return Err((
            400,
            format!("the context is at most {CONTEXT_MAX} characters"),
        ));
    }
    // What the owner did with the picked option's steps, for the agent that waits.
    let steps_note = match steps_run.filter(|v| !v.is_null()) {
        None => None,
        Some(run) => {
            if card.multi_select {
                return Err((400, "steps_run is for a card that picks one option".into()));
            }
            let n = card
                .pick(answer)
                .and_then(|o| card.options.iter().position(|x| std::ptr::eq(x, o)))
                .ok_or((
                    400,
                    "steps_run needs an answer that picks an option".to_string(),
                ))?;
            Some(
                crate::ownersteps::steps_run_note(d, task, &current, &card, n, run)
                    .map_err(|e| (400, e))?,
            )
        }
    };
    let context_with_steps = match (context, &steps_note) {
        (Some(c), Some(n)) => Some(format!("{c}\n{n}")),
        (None, Some(n)) => Some(n.clone()),
        (c, None) => c.map(String::from),
    };
    let context = context_with_steps.as_deref();
    let multi = if card.multi_select {
        let a = answer.trim();
        let is_list = !a.is_empty()
            && a.chars()
                .all(|c| c.is_ascii_digit() || c == ',' || c.is_whitespace());
        if is_list {
            let picked = card.pick_many(a).map_err(|e| (400, e))?;
            Some(
                picked
                    .iter()
                    .map(|o| o.label.as_str())
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        } else {
            None
        }
    } else {
        None
    };
    let text = match multi {
        Some(t) => t,
        None => match card.pick(answer) {
            Some(o) => o.label.clone(),
            None if answer.trim().is_empty() => return Err((400, "an answer needs text".into())),
            None if answer.trim().parse::<usize>().is_ok() => {
                return Err((400, format!("there is no option {}", answer.trim())))
            }
            None => format!("Other: {}", answer.trim()),
        },
    };
    // The answer as it is kept. An errand's "context" is MASON's record of what it ran.
    let stored = match (actor, context) {
        (Actor::Errand, Some(ran)) if !ran.is_empty() => format!("{text}\n{ran}"),
        (Actor::Errand, _) => text.clone(),
        _ => with_context(&text, context),
    };
    let picked = card
        .pick(answer)
        .and_then(|o| card.options.iter().position(|x| std::ptr::eq(x, o)));
    // Every option the answer picks, by number.
    let chosen: Vec<usize> = if card.multi_select {
        card.pick_many(answer.trim())
            .map(|p| {
                p.iter()
                    .filter_map(|o| card.options.iter().position(|x| std::ptr::eq(x, *o)))
                    .collect()
            })
            .unwrap_or_else(|_| picked.into_iter().collect())
    } else {
        picked.into_iter().collect()
    };
    let asked = diagnosis.is_none() && t.state == State::NeedsAttention;
    // MASON's own two options are the owner's alone (task 4638).
    let look_again = asked
        && chosen
            .iter()
            .any(|i| crate::movedcard::is_look_again(&card.options[*i]));
    let grant = crate::agentrun::offered(d, task.0, &current)
        .filter(|o| asked && chosen.contains(&o.option));
    if actor != Actor::Owner && (look_again || grant.is_some()) {
        return Err((
            403,
            "only the owner may let MASON start a workflow or ask for the question afresh".into(),
        ));
    }
    // At the review round cap triage may pick one more round and nothing else: landing and
    // cancelling are the owner's call (task 2096).
    if actor == Actor::Triage
        && card.key == crate::reviewcap::KEY
        && picked != Some(crate::reviewcap::ROUND_OPTION)
    {
        return Err((
            403,
            "triage may not answer this: at the review round cap it may only pick one more round; landing or cancelling is the owner's call"
                .into(),
        ));
    }
    // The per-task budget card (task 2171) is the owner's: neither triage nor the clock answers.
    if actor != Actor::Owner && card.key == crate::task_budget::KEY {
        return Err((
            403,
            "the per-task budget card is the owner's to answer".into(),
        ));
    }
    if actor == Actor::Fact && (diagnosis.is_some() || card.key == crate::reviewcap::KEY) {
        return Err((
            403,
            "a project fact answers only an agent's question".into(),
        ));
    }
    // A run's result is MASON's own words; the session's are checked before this.
    if actor == Actor::Errand && diagnosis.is_some() {
        return Err((403, "an errand answers only an agent's question".into()));
    }
    if matches!(actor, Actor::Triage | Actor::Fact) {
        triage_may_answer(&card, &text, diagnosis.as_ref(), picked)?;
    }
    if actor == Actor::Expiry {
        let stored_card = diagnosis
            .as_ref()
            .map(|r| serde_json::from_str::<Value>(&r.card).unwrap_or(Value::Null));
        if picked.is_none() || crate::owner_wait::takeable(&card, stored_card.as_ref()) != picked {
            return Err((
                403,
                "the clock may not answer this: it is not a low-risk card's recommended option"
                    .into(),
            ));
        }
    }
    // An agent's option may name tasks to wait for (task 4302).
    let waits = match picked {
        Some(i) if diagnosis.is_none() && t.state == State::NeedsAttention => {
            card.options[i].wait_for.as_slice()
        }
        _ => &[],
    };
    if let (Some(option), false) = (picked, waits.is_empty()) {
        if actor != Actor::Owner {
            return Err((
                403,
                "only the owner's answer starts a wait for another task".into(),
            ));
        }
        let decision = t.decision.expect("checked by card_of");
        if let Some(said) = crate::deferred::hold(
            d, &w, task, decision.0, option, &current, who, context, waits,
        )? {
            return Ok(Answer::Held(said));
        }
    }
    let stored = match actor {
        Actor::Owner => stored,
        Actor::Triage => format!("{stored}\n{TRIAGE_NOTE}"),
        Actor::Expiry => format!("{stored}\n{EXPIRY_NOTE}"),
        Actor::Fact => format!("{stored}\n{FACT_NOTE}"),
        Actor::Errand => format!("{stored}\n{ERRAND_NOTE}"),
    };
    // What the resumed agent is told of MASON's own options (task 4638).
    let mut stored = stored;
    if asked {
        if let Some(offer) = &grant {
            let said = crate::agentrun::grant(d, task.0, offer).map_err(|e| (409, e))?;
            stored = format!("{stored}\n{said}");
        }
        if let Some(m) = crate::movedcard::now(d, task, &current) {
            stored = format!("{stored}\n{}", crate::movedcard::note(&m, look_again));
        }
    }
    // Who is on record as having answered.
    let record = |d: &Daemon, ask: &str| match actor {
        Actor::Owner => remember(d, task, ask, &stored),
        Actor::Triage => remember_by(d, task, ask, &stored, "Triage"),
        Actor::Expiry => remember_by(d, task, ask, &stored, "The clock"),
        Actor::Fact => remember_by(d, task, ask, &stored, "A project fact"),
        Actor::Errand => remember_by(d, task, ask, &stored, "The pipeline"),
    };
    let intervened = |d: &Daemon| {
        // Triage's answers are counted by its own rows, not as the owner's interventions.
        if actor == Actor::Owner {
            intervene(d, "answer", Some(task), who, &stored, "");
        }
    };
    if let Some(row) = &diagnosis {
        // Written first: the retried step reads it as it starts.
        let before = decisions_len(d, task);
        record(d, &card.ask);
        if let Err(why) =
            crate::diagnose::answer_card(d, row, picked, answer.trim(), context, actor)
        {
            forget_after(d, task, before);
            return Err((409, why));
        }
        intervened(d);
        return Ok(Answer::Given(stored));
    }
    let def = d
        .pinned_def(&t.def)
        .filter(|_| !t.def.is_empty())
        .unwrap_or_else(|| d.current_def(t.project));
    let mut step = def
        .first_in(State::Developing)
        .map(|s| s.name.clone())
        .unwrap_or_default();
    // An explorer's close waiting for a veto (s254): "Close now" closes it; any other answer
    // reopens it, back in exploring with the owner's words.
    if actor != Actor::Owner && matches!(d.store.explore_close(task.0), Ok(Some(_))) {
        return Err((
            403,
            "an explorer's close is the owner's to confirm; triage may not answer it".into(),
        ));
    }
    if let Ok(Some(close)) = d.store.explore_close(task.0) {
        let _ = d.store.clear_explore_close(task.0);
        if text.starts_with(crate::closer::CLOSE_NOW) {
            d.emit(EventKind::ClosedNoChange {
                task,
                reason: crate::closer::reason(&close),
            })
            .map_err(|e| match e {
                StoreError::Rejected(r) => (409, format!("not allowed: {r:?}")),
                other => (500, other.to_string()),
            })?;
            intervened(d);
            return Ok(Answer::Given(stored));
        }
        step = def
            .first_in(State::Exploring)
            .map(|s| s.name.clone())
            .unwrap_or(step);
    }
    let decision = t.decision.expect("checked by card_of");
    // The pipeline's card at the review round cap (task 1381): land and cancel are carried out
    // here; any other answer is one more round, the ordinary way back to develop.
    let capped = crate::reviewcap::pending(d, task, &card.key, &current);
    if let Some(capped) = &capped {
        let before = decisions_len(d, task);
        let done = match picked {
            Some(crate::reviewcap::LAND_OPTION) => {
                record(d, &card.ask);
                Some(crate::reviewcap::land(d, t, capped, decision, &stored))
            }
            Some(crate::reviewcap::CANCEL_OPTION) => {
                record(d, &card.ask);
                Some(crate::reviewcap::cancel(d, task, capped))
            }
            _ => {
                step = capped.back_to(&def).unwrap_or(step);
                None
            }
        };
        if let Some(done) = done {
            if let Err(why) = done {
                forget_after(d, task, before);
                return Err(why);
            }
            intervened(d);
            return Ok(Answer::Given(stored));
        }
    }
    // The per-task budget card: "cancel" cancels; any other answer raises the limit and the
    // task resumes in the category it was held in.
    if crate::task_budget::pending(d, task, &card.key) {
        if picked == Some(crate::task_budget::CANCEL_OPTION) {
            record(d, &card.ask);
            d.emit(EventKind::Canceled {
                task,
                delete_branch: false,
            })
            .map_err(|e| match e {
                StoreError::Rejected(r) => (409, format!("not allowed: {r:?}")),
                other => (500, other.to_string()),
            })?;
            crate::task_budget::released(d, task);
            intervened(d);
            return Ok(Answer::Given(stored));
        }
        if crate::task_budget::raised(d, task).as_deref() == Some("Exploring") {
            step = def
                .first_in(State::Exploring)
                .map(|s| s.name.clone())
                .unwrap_or(step);
        }
    }
    record(d, &card.ask);
    d.emit(EventKind::Answered {
        task,
        decision,
        answer: stored.clone(),
        step,
    })
    .map_err(|e| match e {
        StoreError::Rejected(r) => (409, format!("not allowed: {r:?}")),
        other => (500, other.to_string()),
    })?;
    if let Some(capped) = &capped {
        crate::reviewcap::decided(d, task, capped, crate::reviewcap::CapDecision::Round);
    }
    intervened(d);
    Ok(Answer::Given(stored))
}

/// The guard in front of every answer by triage: the question must be one it may answer, the
/// answer must not carry out what it may not do, and a failure card is answered by an option
/// whose actions it may take.
fn triage_may_answer(
    card: &Card,
    text: &str,
    diagnosis: Option<&mason_store::DiagnosisRow>,
    picked: Option<usize>,
) -> Result<(), Refusal> {
    let refuse = |why: String| Err((403, format!("triage may not answer this: {why}")));
    // The review-cap card has "land it now" among its options; only the one it may pick is read.
    let capped = card.key == crate::reviewcap::KEY;
    if let Some(why) = crate::triageguard::question_refusal(card, diagnosis.is_none() && !capped) {
        return refuse(why);
    }
    if let Some(row) = diagnosis {
        let Some(i) = picked else {
            return refuse("a failure card is answered by choosing one of its options".into());
        };
        let stored: Value = serde_json::from_str(&row.card).unwrap_or(Value::Null);
        let opt = &stored["options"][i];
        let label = card.options.get(i).map_or("", |o| o.label.as_str());
        if let Some(why) = crate::triageguard::option_refusal(
            label,
            card.options.get(i).map_or(Default::default(), |o| o.who),
            &opt["action"],
        ) {
            return refuse(why);
        }
    } else if let Some(why) = crate::triageguard::answer_refusal(text) {
        return refuse(why);
    } else if picked.is_none() {
        if let Some(why) = crate::triageguard::wait_refusal(card, text) {
            return refuse(why);
        }
    }
    Ok(())
}

/// Keep what the owner decided where the resumed agent will read it.
pub fn remember(d: &Daemon, task: TaskId, ask: &str, answer: &str) {
    remember_by(d, task, ask, answer, "The owner");
}

/// [`remember`] for an answer by `by` ("Triage" is not the owner, and the next agent is told so).
fn remember_by(d: &Daemon, task: TaskId, ask: &str, answer: &str, by: &str) {
    use std::io::Write;
    let dir = d.cfg.task_dir(task.0);
    let _ = std::fs::create_dir_all(&dir);
    let entry = format!("You asked: {ask}\n{by} answered: {answer}\n");
    // The same Q/A is kept once (task 2170).
    if std::fs::read_to_string(dir.join("decisions.txt")).is_ok_and(|t| t.contains(&entry)) {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("decisions.txt"))
    {
        let _ = writeln!(f, "{entry}");
    }
}

/// What an acknowledgement of an earlier answer starts with.
pub const ACK_PREFIX: &str = "(acknowledged, not asked again) ";

/// An answer without any acknowledgement prefix: the owner's own words.
pub fn strip_ack(answer: &str) -> &str {
    let mut a = answer;
    while let Some(rest) = a.strip_prefix(ACK_PREFIX) {
        a = rest;
    }
    a
}

/// The most `decisions.txt` a develop prompt includes.
pub const DECISIONS_PROMPT_MAX: usize = 32 * 1024;

/// `text` limited to its last [`DECISIONS_PROMPT_MAX`] bytes, with a note when older ones are cut.
pub fn trim_decisions(text: &str) -> String {
    if text.len() <= DECISIONS_PROMPT_MAX {
        return text.to_string();
    }
    let mut cut = text.len() - DECISIONS_PROMPT_MAX;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    format!(
        "(older decisions were trimmed; only the last {} KB follow)\n{}",
        DECISIONS_PROMPT_MAX / 1024,
        &text[cut..]
    )
}

/// How many acknowledgements of `key` the task has had since the owner's last real answer.
pub fn acks_since_answer(d: &Daemon, task: TaskId, key: &str) -> u32 {
    let Ok(w) = d.world() else { return 0 };
    let mut n = 0;
    for x in w.decisions.values().filter(|x| x.task == task) {
        let Some(a) = x.answer.as_deref() else {
            continue;
        };
        if a.starts_with(ACK_PREFIX) {
            let same = serde_json::from_str::<Value>(&x.question)
                .ok()
                .and_then(|v| Card::from_json(&v))
                .is_some_and(|c| c.key == key);
            if same {
                n += 1;
            }
        } else {
            n = 0;
        }
    }
    n
}

fn decisions_len(d: &Daemon, task: TaskId) -> u64 {
    std::fs::metadata(d.cfg.task_dir(task.0).join("decisions.txt")).map_or(0, |m| m.len())
}

/// Take back what [`remember`] added after `len`: the answer could not be carried out.
fn forget_after(d: &Daemon, task: TaskId, len: u64) {
    let path = d.cfg.task_dir(task.0).join("decisions.txt");
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = f.set_len(len);
    }
}

/// An earlier answer to a question about the same thing (same `key`), if the
/// task has had one. A gate that fails again after the owner answered is
/// acknowledged with that answer rather than asked again, so there are no loops.
pub fn earlier_answer(d: &Daemon, task: TaskId, key: &str) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    let w = d.world().ok()?;
    w.decisions
        .values()
        .filter(|x| x.task == task)
        .filter_map(|x| {
            let v: Value = serde_json::from_str(&x.question).ok()?;
            (Card::from_json(&v)?.key == key)
                .then(|| x.answer.clone())
                .flatten()
        })
        .next_back()
        // "Look again" put the question back: it answered nothing (task 4638).
        .filter(|a| !crate::movedcard::looked_again(a))
}

// ---- pauses ----------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// Claiming a queued task.
    Claim,
    /// Starting a step of an admitted task.
    Step,
    /// A landing step.
    Landing,
}

fn applies(mode: &str, what: What) -> bool {
    matches!(
        (mode, what),
        ("all", _) | ("claims", What::Claim) | ("landing", What::Landing)
    )
}

/// The pause that stops `what` for `project`, if one is in force.
pub fn paused(d: &Daemon, project: &str, what: What) -> Option<PauseRow> {
    paused_in(&d.store.pauses(now_ms()).ok()?, project, what).cloned()
}

/// [`paused`] from the pauses in force, already read.
pub fn paused_in<'a>(rows: &'a [PauseRow], project: &str, what: What) -> Option<&'a PauseRow> {
    rows.iter()
        .find(|p| (p.project.is_empty() || p.project == project) && applies(&p.mode, what))
}

/// A pause in the words a waiting task shows: "paused by brian (landing for mason)".
pub fn pause_words(p: &PauseRow) -> String {
    let scope = if p.project.is_empty() {
        "everything"
    } else {
        &p.project
    };
    format!("paused by {} ({} for {scope})", p.owner, p.mode)
}

pub const MODES: &[&str] = &["all", "claims", "landing"];

/// Pause for a time: all work (it stops at the next step boundary), new
/// claims only, or landing only; one project or all. A pause is a runtime
/// override, so it carries an owner and an expiry.
pub fn pause(
    d: &Arc<Daemon>,
    project: &str,
    mode: &str,
    owner: &str,
    secs: u64,
) -> Result<(), String> {
    if !MODES.contains(&mode) {
        return Err(format!("mode is one of {}", MODES.join(", ")));
    }
    if secs == 0 {
        return Err("a pause needs an expiry".into());
    }
    if !project.is_empty() && d.project_id_by_name(project).is_none() {
        return Err(format!("no project {project:?}"));
    }
    let now = now_ms();
    d.store
        .add_pause(project, mode, owner, now, now + secs * 1000)
        .map_err(|e| e.to_string())?;
    d.poke();
    Ok(())
}

pub fn resume(d: &Arc<Daemon>, project: &str, mode: &str) -> Result<usize, String> {
    let n = d
        .store
        .remove_pauses(project, mode, now_ms())
        .map_err(|e| e.to_string())?;
    // Claims that were held back can go now, and so can the landing queue.
    d.admit();
    d.landing.wake();
    d.poke();
    Ok(n)
}

// ---- alerts ----------------------------------------------------------------

/// How long a lost step host keeps its alert.
const HOST_LOSS_ALERT_MS: u64 = 3_600_000;
/// Hosts of different tasks lost within this long of each other were lost together.
const TOGETHER_MS: u64 = 5_000;

/// The boot time every report names when each says the Mac restarted (#2009).
fn shared_restart<'a>(details: impl Iterator<Item = &'a str>) -> Option<String> {
    let mark = mason_step_host::registry::RESTART_MARK;
    let mut at: Option<&str> = None;
    for d in details {
        let rest = d.split_once(mark)?.1;
        let t = rest.split_once(" (boot time)")?.0;
        if at.is_some_and(|a| a != t) {
            return None;
        }
        at = Some(t);
    }
    at.map(str::to_string)
}

/// Alerts for lost step hosts (oldest first in `rows`): one for each cluster of
/// two or more tasks' hosts lost within five seconds of each other ("something
/// killed them"), and one for a task whose host was lost again after its step
/// was already re-run once. A single loss that the re-run answered is only in
/// the task's history.
pub fn host_loss_alerts(rows: &[mason_store::HostLossRow]) -> Vec<(String, String, String)> {
    let mut rows: Vec<&mason_store::HostLossRow> = rows.iter().collect();
    rows.sort_by(|a, b| (a.lost_at_ms, &a.host_id).cmp(&(b.lost_at_ms, &b.host_id)));
    let mut clusters: Vec<Vec<&mason_store::HostLossRow>> = vec![];
    for r in &rows {
        match clusters.last_mut() {
            Some(c)
                if r.lost_at_ms
                    .saturating_sub(c.last().map_or(0, |l| l.lost_at_ms))
                    <= TOGETHER_MS =>
            {
                c.push(r)
            }
            _ => clusters.push(vec![r]),
        }
    }
    let mut out = vec![];
    let mut together = std::collections::HashSet::new();
    for c in &clusters {
        let mut tasks: Vec<u64> = c.iter().map(|r| r.task).collect();
        tasks.sort_unstable();
        tasks.dedup();
        if tasks.len() < 2 {
            continue;
        }
        together.extend(c.iter().map(|r| r.host_id.clone()));
        let list = tasks
            .iter()
            .map(|t| format!("#{t}"))
            .collect::<Vec<_>>()
            .join(", ");
        let details = c
            .iter()
            .map(|r| format!("task #{} {}: {}", r.task, r.step, r.detail))
            .collect::<Vec<_>>()
            .join("; ");
        let cause = match shared_restart(c.iter().map(|r| r.detail.as_str())) {
            Some(at) => format!("lost in the restart at {at}"),
            None => "something killed them".to_string(),
        };
        out.push((
            format!("hosts_lost_together:{}", c[0].host_id),
            "host_lost".into(),
            format!(
                "{} step hosts were lost at the same time (tasks {list}): {cause}. {details}",
                c.len()
            ),
        ));
    }
    for r in &rows {
        let earlier = rows
            .iter()
            .any(|e| e.task == r.task && e.lost_at_ms < r.lost_at_ms && e.host_id != r.host_id);
        if earlier && !together.contains(&r.host_id) {
            out.push((
                format!("host_lost:{}", r.host_id),
                "host_lost".into(),
                format!(
                    "Task #{}: the step host of `{}` was lost again: {}",
                    r.task, r.step, r.detail
                ),
            ));
        }
    }
    out
}

/// How old a measurement of the directories may be before it is made again.
const DISK_SIZES_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(300);

/// A known-red entry older than a week whose fix task is not moving (none, gone, failed,
/// canceled, waiting, or landed with the test still red). One alert per entry.
pub const LEDGER_STALE_MS: u64 = 7 * 86_400_000;

/// Those entries, each with its fix task's state (`None`: no fix task, or one that is gone).
fn stale_entries(
    d: &Daemon,
    w: &mason_engine::World,
    now: u64,
) -> Vec<(mason_store::LedgerRow, Option<State>)> {
    let mut out = vec![];
    for r in d.store.ledger().unwrap_or_default() {
        // An owner's quarantine and an automatic flake quarantine (which expires by itself) are
        // not known-red entries waiting for a fix.
        if r.source == "owner" || r.source == "flaky" || now.saturating_sub(r.at) < LEDGER_STALE_MS
        {
            continue;
        }
        let state = r
            .fix_task
            .and_then(|n| w.tasks.get(&TaskId(n)))
            .map(|t| t.state);
        let moving = matches!(
            state,
            Some(
                State::Exploring
                    | State::Developing
                    | State::Testing
                    | State::Review
                    | State::Landing
            )
        );
        if !moving {
            out.push((r, state));
        }
    }
    out
}

fn ledger_alerts(d: &Daemon, w: &mason_engine::World, now: u64) -> Vec<(String, String, String)> {
    let mut out = vec![];
    for (r, state) in stale_entries(d, w, now) {
        let fix = match r.fix_task {
            Some(n) => format!(
                "fix task #{n} is {}",
                state.map_or("gone".to_string(), |s| format!("{s:?}").to_lowercase())
            ),
            None => "no fix task".to_string(),
        };
        out.push((
            format!("known-red:{}:{}", r.suite, r.test),
            "known_red".into(),
            if r.source == "base" && r.expires_at <= now {
                format!(
                    "{} :: {} has been red at the base for {} days, its known-red entry has expired and excuses nothing, and {fix}. Fix it, or quarantine it as the owner (source owner, with an expiry)",
                    r.suite,
                    r.test,
                    now.saturating_sub(r.at) / 86_400_000
                )
            } else {
                format!(
                    "{} :: {} has been red at the base for {} days and {fix}",
                    r.suite,
                    r.test,
                    now.saturating_sub(r.at) / 86_400_000
                )
            },
        ));
    }
    out
}

/// The project a ledger entry belongs to (the ledger does not keep it): its old fix task's,
/// else the one project whose repository has the commit the red was first seen at (of several,
/// the one whose definition has the suite). `None` when that does not name exactly one.
fn entry_project(
    d: &Daemon,
    w: &mason_engine::World,
    r: &mason_store::LedgerRow,
) -> Option<ProjectId> {
    if let Some(t) = r.fix_task.and_then(|n| w.tasks.get(&TaskId(n))) {
        return Some(t.project);
    }
    if r.first_base.is_empty() {
        return None;
    }
    let commit = format!("{}^{{commit}}", r.first_base);
    let mut has: Vec<ProjectId> = d
        .projects()
        .iter()
        .filter(|(_, p)| mason_landing::git::ok(&p.path, &["cat-file", "-e", &commit]))
        .map(|(id, _)| *id)
        .collect();
    if has.len() > 1 {
        let suite = crate::baselift::base_suite(&r.suite);
        has.retain(|id| {
            let def = d.current_def(*id);
            def.testing.suites.iter().any(|s| s.name == suite)
        });
    }
    match has[..] {
        [one] => Some(one),
        _ => None,
    }
}

/// File the fix task of each stale entry that has none, or whose fix task is gone or canceled
/// (s1469). Once filed the entry names it, so the next pass files nothing. The entry's alert
/// stays while there is no task to point it at.
fn file_missing_fixes(d: &Arc<Daemon>, now: u64) {
    let Ok(w) = d.world() else { return };
    let owed = crate::suites::owed_reruns(d);
    for (r, state) in stale_entries(d, &w, now) {
        if !matches!(state, None | Some(State::Canceled)) {
            continue;
        }
        // A canceled fix is first owed one re-run; only a red one files the next.
        if owed.iter().any(|(_, s, t)| *s == r.suite && *t == r.test) {
            continue;
        }
        let Some(pid) = entry_project(d, &w, &r) else {
            continue;
        };
        let log = "(none kept: filed because the known-red entry had no fix task)";
        if let Some(n) = file_entry_fix(d, pid, &r, log, None) {
            tracing::info!(suite = %r.suite, test = %r.test, task = n, "filed the fix of a known-red entry");
        }
    }
}

/// File (or find) the fix task of one known-red entry and point the entry at it. `follows` is a
/// landed or failed fix task the new one links.
fn file_entry_fix(
    d: &Arc<Daemon>,
    pid: ProjectId,
    r: &mason_store::LedgerRow,
    log_tail: &str,
    follows: Option<u64>,
) -> Option<u64> {
    let name = d.projects().get(&pid).map(|p| p.id.clone())?;
    let suite = crate::baselift::base_suite(&r.suite);
    let cmd = d
        .current_def(pid)
        .testing
        .suites
        .iter()
        .find(|s| s.name == suite)
        .map_or_else(
            || format!("(the command of `{suite}`)"),
            |s| s.command.clone(),
        );
    let seen = crate::basecheck::Seen {
        project: pid,
        project_name: &name,
        task: 0,
        step: &r.suite,
        base: &r.first_base,
        cmd: &cmd,
        log_tail,
        run: None,
        follows,
    };
    crate::basecheck::fix_entry(d, &r.suite, &seen, &r.test)
}

/// A project frozen over its ceiling with no fix task in sight: for each entry whose fix task is
/// not open (none, gone, failed, canceled, or landed with the test still red after its re-run),
/// file an urgent fix at once, linking the old task and carrying the re-run's note. Entries
/// with an open fix are left alone (#2655). Whether anything was filed.
fn file_freeze_fixes(d: &Arc<Daemon>, w: &mason_engine::World, pid: ProjectId, now: u64) -> bool {
    let Some(name) = d.projects().get(&pid).map(|p| p.id.clone()) else {
        return false;
    };
    let mut any = false;
    for r in d.store.ledger().unwrap_or_default() {
        if r.source != "base" || r.expires_at <= now || r.project != name {
            continue;
        }
        let state = r
            .fix_task
            .and_then(|n| w.tasks.get(&TaskId(n)))
            .map(|t| t.state);
        if state.is_some_and(|s| !s.is_terminal()) {
            continue;
        }
        let log = format!("{}\n{}", r.note, r.first_error);
        if file_entry_fix(d, pid, &r, log.trim(), r.fix_task).is_some() {
            any = true;
        }
    }
    any
}

/// The periodic pass: file what a stale known-red entry lacks, hold landing to the known-red
/// ceiling, then bring the alerts up to date.
pub fn alert_pass(d: &Arc<Daemon>) -> (Vec<String>, Vec<String>) {
    let _ = d.store.ledger_adopt_exhausted();
    file_missing_fixes(d, now_ms());
    known_red_ceiling_pass(d, now_ms());
    crate::suites::resume_owed_reruns(d);
    sync_alerts(d)
}

/// The ceiling each project was last seen with (`known_red_max` of its landing.toml), for the
/// header, which must not read the base branch on every call.
/// `known_red_max` of `project` as the last pass read it; the default before the first pass.
pub fn known_red_max_of(d: &Daemon, project: &str) -> usize {
    d.known_red_max
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(project)
        .copied()
        .unwrap_or(mason_landing::config::DEFAULT_KNOWN_RED_MAX)
}

/// The default `ledger_rerun_grace`, in ms.
const DEFAULT_RERUN_GRACE_MS: u64 = 2 * 3_600_000;

/// `ledger_rerun_grace` of `project` as the last pass read it, in ms; 2 hours before the first.
pub fn rerun_grace_ms(d: &Daemon, project: &str) -> u64 {
    d.known_red_grace
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(project)
        .copied()
        .unwrap_or(DEFAULT_RERUN_GRACE_MS)
}

/// When the landed fix of a base-red entry landed, if its re-run is still owed: the fix task is
/// landed and no re-run has reopened the entry (#2978). `None` for any other entry.
pub fn owed_landed_at(w: &mason_engine::World, r: &mason_store::LedgerRow) -> Option<u64> {
    if r.source == "owner" || r.source == "flaky" {
        return None;
    }
    let n = r.fix_task?;
    let t = w.tasks.get(&TaskId(n))?;
    (t.state == State::Landed && !r.note.starts_with(&crate::suites::reopened_note_of(n)))
        .then_some(t.state_entered_at.0)
}

/// The project name a ledger entry counts for, if it can be placed.
fn entry_project_name(
    d: &Daemon,
    w: &mason_engine::World,
    r: &mason_store::LedgerRow,
) -> Option<String> {
    if r.project.is_empty() {
        entry_project(d, w, r).and_then(|pid| d.projects().get(&pid).map(|p| p.id.clone()))
    } else {
        Some(r.project.clone())
    }
}

/// The cause an entry counts under: its fix task when it has one, else its normalised
/// `first_error` signature; an entry with neither is a cause of its own.
fn cause_key(r: &mason_store::LedgerRow) -> String {
    if let Some(n) = r.fix_task {
        return format!("fix:{n}");
    }
    let e = r.first_error.trim();
    if e.is_empty() {
        format!("test:{}/{}", r.suite, r.test)
    } else {
        format!("err:{e}")
    }
}

/// Does `known_red_max` count the entry? An unexpired base-red one, except one the exit-script
/// coverage job put there (task 3745): no landing caused it lately and it has a fix task, so
/// dozens of old failures becoming visible at once must not freeze landing.
/// A `mason:exhausted` entry (source `exhausted`) never counts: clearing it must not freeze
/// landing.
fn counts_toward_ceiling(r: &mason_store::LedgerRow, now: u64) -> bool {
    r.source == "base" && r.expires_at > now && r.owner != crate::exitcov_reds::LEDGER_OWNER
}

/// Unexpired base-red ledger entries per project name that count toward `known_red_max`, as
/// `(causes, tests)`: tests sharing a fix task (or, without one, a `first_error` signature) are
/// one cause (#3171). An entry from before the ledger kept its project is placed by
/// [`entry_project`]; one that cannot be placed counts for none. An entry whose fix landed more
/// than `ledger_rerun_grace` ago and whose re-run is still owed does not count (#2978); a re-run
/// that fails restores it.
pub fn known_red_tally(
    d: &Daemon,
    w: &mason_engine::World,
    now: u64,
) -> std::collections::BTreeMap<String, (usize, usize)> {
    known_red_tally_in(d, w, now, &d.store.ledger().unwrap_or_default())
}

/// [`known_red_tally`] from the ledger, already read.
pub fn known_red_tally_in(
    d: &Daemon,
    w: &mason_engine::World,
    now: u64,
    ledger: &[mason_store::LedgerRow],
) -> std::collections::BTreeMap<String, (usize, usize)> {
    let mut causes: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        Default::default();
    let mut tests: std::collections::BTreeMap<String, usize> = Default::default();
    for r in ledger {
        if !counts_toward_ceiling(r, now) {
            continue;
        }
        if let Some(n) = entry_project_name(d, w, r) {
            if owed_landed_at(w, r).is_some_and(|at| now.saturating_sub(at) > rerun_grace_ms(d, &n))
            {
                continue;
            }
            causes.entry(n.clone()).or_default().insert(cause_key(r));
            *tests.entry(n).or_insert(0) += 1;
        }
    }
    causes
        .into_iter()
        .map(|(n, c)| {
            let t = tests.get(&n).copied().unwrap_or(0);
            (n, (c.len(), t))
        })
        .collect()
}

/// Distinct known-red causes per project name; what `known_red_max` is compared with.
pub fn known_red_counts(
    d: &Daemon,
    w: &mason_engine::World,
    now: u64,
) -> std::collections::BTreeMap<String, usize> {
    known_red_tally(d, w, now)
        .into_iter()
        .map(|(n, (c, _))| (n, c))
        .collect()
}

/// Per project name: the counted entries whose landed fix still owes its re-run, and the same
/// number past the grace (not counted).
pub fn known_red_owed(
    d: &Daemon,
    w: &mason_engine::World,
    now: u64,
) -> std::collections::BTreeMap<String, (usize, usize)> {
    let mut out: std::collections::BTreeMap<String, (usize, usize)> = Default::default();
    for r in d.store.ledger().unwrap_or_default() {
        if !counts_toward_ceiling(&r, now) {
            continue;
        }
        let (Some(at), Some(n)) = (owed_landed_at(w, &r), entry_project_name(d, w, &r)) else {
            continue;
        };
        let e = out.entry(n.clone()).or_default();
        if now.saturating_sub(at) > rerun_grace_ms(d, &n) {
            e.1 += 1;
        } else {
            e.0 += 1;
        }
    }
    out
}

/// `mason quarantine rerun --project P` (#2978): start now the ledger re-runs that landed fixes of
/// `project` still owe. Only the owner's identity may; the error is `(status, text)`.
pub fn rerun_owed(d: &Arc<Daemon>, who: &str, project: &str) -> Result<Vec<u64>, (u16, String)> {
    if !is_owner(d, who) {
        return Err((
            403,
            format!("{who:?} is not the owner's identity; only the owner can start the ledger re-runs of landed fixes"),
        ));
    }
    if project.is_empty() {
        return Err((400, "name the `project`".into()));
    }
    Ok(crate::suites::rerun_owed_for(d, project))
}

/// Is the project frozen on known-red entries or on its base: a freeze row, or more counted
/// entries than its ceiling (#2978)? Used to let its fixes past the in-flight cap and to rank
/// the re-runs that would lift the freeze ahead of task checks.
pub fn project_frozen(d: &Daemon, w: &mason_engine::World, project: &str, now: u64) -> bool {
    project_frozen_in(
        d,
        w,
        project,
        now,
        &d.store.ledger().unwrap_or_default(),
        &d.store.freezes().unwrap_or_default(),
    )
}

/// [`project_frozen`] from the ledger and the freezes, already read.
pub fn project_frozen_in(
    d: &Daemon,
    w: &mason_engine::World,
    project: &str,
    now: u64,
    ledger: &[mason_store::LedgerRow],
    freezes: &[mason_store::FreezeRow],
) -> bool {
    freezes.iter().any(|f| f.project == project)
        || known_red_tally_in(d, w, now, ledger)
            .get(project)
            .is_some_and(|(n, _)| *n > known_red_max_of(d, project))
}

/// Does a frozen `project` let task `t` past `max_in_flight`: it is the fix task of one of the
/// project's unexpired base-red entries, or of its freeze?
pub fn is_freeze_fix(d: &Daemon, w: &mason_engine::World, t: &Task, now: u64) -> bool {
    is_freeze_fix_in(
        d,
        w,
        t,
        now,
        &d.store.ledger().unwrap_or_default(),
        &d.store.freezes().unwrap_or_default(),
    )
}

/// [`is_freeze_fix`] from the ledger and the freezes, already read.
pub fn is_freeze_fix_in(
    d: &Daemon,
    w: &mason_engine::World,
    t: &Task,
    now: u64,
    ledger: &[mason_store::LedgerRow],
    freezes: &[mason_store::FreezeRow],
) -> bool {
    let Some(name) = d.project(t.project).map(|p| p.id.clone()) else {
        return false;
    };
    let fix_of_entry = ledger.iter().any(|r| {
        r.source == "base" && r.expires_at > now && r.project == name && r.fix_task == Some(t.id.0)
    });
    (fix_of_entry
        || freezes
            .iter()
            .any(|f| f.project == name && f.fix_task == Some(t.id.0)))
        && project_frozen_in(d, w, &name, now, ledger, freezes)
}

/// Freeze landing for a project whose unexpired known-red entries exceed its `known_red_max`
/// (source `known-red-ceiling`), and lift that freeze when the count is back at the ceiling.
/// Another source's freeze is never replaced. The freeze names the oldest live fix task so that
/// fixes can pass it.
pub fn known_red_ceiling_pass(d: &Arc<Daemon>, now: u64) {
    let Ok(w) = d.world() else { return };
    let tally = known_red_tally(d, &w, now);
    for (pid, p) in d.projects() {
        let (n, tests) = tally.get(&p.id).copied().unwrap_or((0, 0));
        let cached = d
            .known_red_max
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&p.id);
        let max = if n > 0 || !cached {
            let cfg = crate::landing::load_config(d, pid).ok();
            let m = cfg
                .as_ref()
                .map_or(mason_landing::config::DEFAULT_KNOWN_RED_MAX, |c| {
                    c.known_red_max
                });
            let g = cfg.as_ref().map_or(DEFAULT_RERUN_GRACE_MS, |c| {
                c.ledger_rerun_grace.as_millis() as u64
            });
            d.known_red_grace
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(p.id.clone(), g);
            d.known_red_max
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(p.id.clone(), m);
            m
        } else {
            known_red_max_of(d, &p.id)
        };
        if n > max {
            let waiting = known_red_owed(d, &w, now).get(&p.id).map_or(0, |o| o.0);
            let reason = if waiting > 0 {
                format!(
                    "{n} known-red causes ({tests} tests) exceed known_red_max = {max} ({waiting} waiting on a re-run of a landed fix)"
                )
            } else {
                format!("{n} known-red causes ({tests} tests) exceed known_red_max = {max}")
            };
            let moving_fix = |w: &mason_engine::World| {
                d.store
                    .ledger()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|r| r.source == "base" && r.expires_at > now && r.project == p.id)
                    .filter_map(|r| r.fix_task)
                    .find(|n| {
                        w.tasks.get(&TaskId(*n)).is_some_and(|t| {
                            !matches!(t.state, State::Landed | State::Canceled | State::Failed)
                        })
                    })
            };
            let mut fix = moving_fix(&w);
            if fix.is_none() {
                // A landed fix still owing its re-run: run it first, and keep landing open
                // meanwhile (nothing could pass the freeze; the re-run costs no session).
                if owed_for_project(d, &p.id) {
                    if d.store.clear_known_red_freeze(&p.id).unwrap_or(false) {
                        d.landing.wake();
                    }
                    continue;
                }
                // Still red, or the fix failed or is gone: start an urgent fix at once.
                if file_freeze_fixes(d, &w, pid, now) {
                    if let Ok(w2) = d.world() {
                        fix = moving_fix(&w2);
                    }
                }
            }
            let _ = d.store.set_known_red_freeze(&p.id, &reason, fix, now);
            d.landing.wake();
        } else if d.store.clear_known_red_freeze(&p.id).unwrap_or(false) {
            d.landing.wake();
        }
    }
}

/// Free disk is below the floor, or a store write was just refused for want of it. Names the
/// free space, the floor and what MASON knows takes room. Exists only while it is true.
fn disk_alert(d: &Daemon, w: &mason_engine::World) -> Option<(String, String, String)> {
    let low = d.broker.disk_low();
    let full = d.store_full_since();
    if low.is_none() && full.is_none() {
        return None;
    }
    let mut text = match low {
        Some(g) => format!(
            "Disk nearly full: {} GB free, floor {} GB; no new compile or agent session starts until there is room",
            crate::disk::gb(g.free_mb),
            crate::disk::gb(g.floor_mb)
        ),
        None => "Disk full: MASON could not write to its store".to_string(),
    };
    if low.is_some() && full.is_some() {
        text.push_str("; a write to the store was refused");
    }
    let held = d.broker.disk_held();
    if held > 0 {
        text.push_str(&format!(
            "; {held} task{} waiting",
            if held == 1 { "" } else { "s" }
        ));
    }
    let sizes = d.disk_sizes.get(
        vec![
            ("task_cache".into(), crate::taskcache::dirs(d, w)),
            ("worktrees".into(), vec![d.cfg.worktrees_dir()]),
        ],
        DISK_SIZES_MAX_AGE,
    );
    let known: Vec<String> = sizes
        .iter()
        .filter(|(_, b)| **b > 0)
        .map(|(n, b)| format!("{n} {:.1} GB", *b as f64 / 1e9))
        .collect();
    if !known.is_empty() {
        text.push_str(&format!(". MASON knows of: {}", known.join(", ")));
    }
    Some(("disk".into(), "disk".into(), text))
}

/// How long `syspolicyd` must have held compiles, unbroken, before the owner is told.
pub const POLICY_HOLD_ALERT_MS: u64 = 30 * 60 * 1000;

/// `syspolicyd` has held compiles for `threshold_ms` or more without a break. `hold` is the
/// broker's (busy %, limit %, since when it has been at or over the limit).
pub fn policy_hold_alert(
    hold: Option<(u32, u32, Option<u64>)>,
    now: u64,
    threshold_ms: u64,
) -> Option<(String, String, String)> {
    let (busy, max, since) = hold?;
    let since = since?;
    let held = now.saturating_sub(since);
    if held < threshold_ms {
        return None;
    }
    Some((
        "syspolicyd".into(),
        "environment".into(),
        format!(
            "macOS's syspolicyd has used {busy}% CPU (limit {max}%) for {} minutes and is holding further compiles; \
             something besides MASON may be swamping it",
            held / 60_000
        ),
    ))
}

/// How long a launch may wait before it is called frozen. the test config key `launch_frozen_ms` overrides it.
pub(crate) const LAUNCH_FROZEN_MS: u64 = 2 * 60 * 1000;

/// The task a host id belongs to: ids start `t<task>r<run>`.
fn launch_task(id: &str) -> Option<u64> {
    id.strip_prefix('t')?.split('r').next()?.parse().ok()
}

/// Whether `syspolicyd` is running, asked of `/usr/bin/pgrep` (Apple's tools do not freeze with
/// it) for at most 2 seconds. None off macOS or when the answer did not come.
pub(crate) fn syspolicyd_running() -> Option<bool> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let mut c = std::process::Command::new("/usr/bin/pgrep")
        .args(["-x", "syspolicyd"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match c.try_wait() {
            Ok(Some(st)) => return Some(st.success()),
            Ok(None) if std::time::Instant::now() < end => {
                std::thread::sleep(std::time::Duration::from_millis(10))
            }
            _ => {
                let _ = c.kill();
                let _ = c.wait();
                return None;
            }
        }
    }
}

/// The alert for step hosts whose launch has waited longer than `threshold_ms` at `now_ms`:
/// how many, the longest and which tasks. `syspolicyd` is the injected answer to "is it running"
/// (None: not known). None when no launch is that old.
pub fn launch_frozen_alert(
    list: &[mason_step_host::launcher::Launching],
    now_ms: u64,
    threshold_ms: u64,
    syspolicyd: impl FnOnce() -> Option<bool>,
) -> Option<(String, String, String)> {
    let old: Vec<_> = list
        .iter()
        .filter(|l| now_ms.saturating_sub(l.since_ms) > threshold_ms)
        .collect();
    if old.is_empty() {
        return None;
    }
    let longest = old
        .iter()
        .map(|l| now_ms.saturating_sub(l.since_ms))
        .max()
        .unwrap_or(0)
        / 1000;
    let mut tasks: Vec<u64> = old.iter().filter_map(|l| launch_task(&l.id)).collect();
    tasks.sort();
    tasks.dedup();
    let which = if tasks.is_empty() {
        String::new()
    } else {
        format!(
            " (tasks {})",
            tasks
                .iter()
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let mut text = format!(
        "{} step host launch(es) frozen{which}: the longest has waited {longest}s without the host coming up",
        old.len()
    );
    match syspolicyd() {
        Some(true) => text.push_str("; syspolicyd is running"),
        Some(false) => text.push_str("; syspolicyd is NOT running"),
        None => {}
    }
    Some(("launch-frozen".into(), "environment".into(), text))
}

/// Bug kinds that alert while one was filed in the last `BUG_WINDOW_MS`.
const ALERT_BUGS: &[&str] = &["thread_panic", "job_panic", "job_spawn", "projection_drift"];
/// Repairs that alert only when the same task needs them again and again.
const REPEAT_BUGS: &[&str] = &["missed_job", "missed_admit"];
pub const BUG_WINDOW_MS: u64 = 24 * 3600 * 1000;
pub const REPEAT_WINDOW_MS: u64 = 3600 * 1000;
pub const REPEAT_COUNT: usize = 3;
/// An event-loop stall this long (ms) alerts, for `STALL_WINDOW_MS`.
pub const STALL_ALERT_MS: u64 = 30_000;
pub const STALL_WINDOW_MS: u64 = 3600 * 1000;

/// The `daemon_bug` alerts for the bug rows `(at_ms, kind, detail)` at time `now`. Pure.
/// `orphan_host` and `leftover_branch` are housekeeping the sweep fixed: no alert.
pub fn bug_alerts(rows: &[(u64, String, String)], now: u64) -> Vec<(String, String, String)> {
    let mut out = vec![];
    for kind in ALERT_BUGS {
        let mine: Vec<_> = rows
            .iter()
            .filter(|(at, k, _)| k == kind && *at + BUG_WINDOW_MS > now && *at <= now)
            .collect();
        if let Some((_, _, detail)) = mine.iter().max_by_key(|(at, _, _)| *at) {
            out.push((
                format!("daemon_bug:{kind}"),
                "daemon_bug".into(),
                format!(
                    "The daemon filed {} {kind} bug(s) in the last 24 hours; latest: {detail}",
                    mine.len()
                ),
            ));
        }
    }
    for kind in REPEAT_BUGS {
        // The task is the number after "task " in the detail.
        let mut by_task: std::collections::BTreeMap<String, Vec<&(u64, String, String)>> =
            Default::default();
        for r in rows
            .iter()
            .filter(|(at, k, _)| k == kind && *at + REPEAT_WINDOW_MS > now && *at <= now)
        {
            let task =
                r.2.strip_prefix("task ")
                    .and_then(|t| t.split_whitespace().next())
                    .unwrap_or("?")
                    .to_string();
            by_task.entry(task).or_default().push(r);
        }
        for (task, hits) in by_task {
            if hits.len() >= REPEAT_COUNT {
                let latest = hits.iter().max_by_key(|r| r.0).map_or("", |r| r.2.as_str());
                out.push((
                    format!("daemon_bug:{kind}:{task}"),
                    "daemon_bug".into(),
                    format!(
                        "The sweep has had to repair task {task} {} times in the last hour ({kind}); the repair is not holding. Latest: {latest}",
                        hits.len()
                    ),
                ));
            }
        }
    }
    out
}

/// The alert for an event-loop stall of `late_ms` that ended at `at_ms`, while it is recent.
pub fn stall_alert(last: Option<(u64, u64)>, now: u64) -> Option<(String, String, String)> {
    let (at, late_ms) = last?;
    (late_ms >= STALL_ALERT_MS && at + STALL_WINDOW_MS > now).then(|| {
        (
            "daemon_bug:stall".into(),
            "daemon_bug".into(),
            format!(
                "The daemon's event loop stalled for {} seconds",
                late_ms / 1000
            ),
        )
    })
}

/// An agent that has been silent past its alert limit, one per running step. Exists
/// until output resumes, the step is stopped for it, or the step ends.
fn silent_alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let silent = d.silent.lock().unwrap_or_else(|e| e.into_inner());
    let mut v: Vec<_> = silent.iter().collect();
    v.sort_by_key(|(run, _)| **run);
    v.into_iter()
        .map(|(run, a)| {
            (
                format!("silent:{run}"),
                "host_lost".to_string(),
                crate::hostloss::silent_alert(a.task, &a.step, a.silent_ms),
            )
        })
        .collect()
}

/// Waits that are not moving, or never can: one per resource and cause.
fn wait_alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let long =
        crate::notify::load(d).map_or(crate::notify::DEFAULT_LONG_WAIT_MS, |s| s.long_wait_ms);
    d.broker
        .wait_alerts(long)
        .into_iter()
        .map(|a| {
            if a.never {
                (
                    format!("never-fits:{}", a.resource),
                    "never_fits".into(),
                    a.text,
                )
            } else {
                (
                    format!("long-wait:{}", a.resource),
                    "long_wait".into(),
                    a.text,
                )
            }
        })
        .collect()
}

/// Whether a landed fix task of an entry of `project` still owes its ledger re-run.
fn owed_for_project(d: &Daemon, project: &str) -> bool {
    let owed = crate::suites::owed_reruns(d);
    d.store
        .ledger()
        .unwrap_or_default()
        .iter()
        .any(|r| r.project == project && owed.iter().any(|(_, s, t)| *s == r.suite && *t == r.test))
}

/// A project over its `known_red_max` whose fix tasks have all landed: landing is not held, but
/// the entries wait on their re-runs. Names the oldest entry whose re-run is still owed.
fn ceiling_alerts(d: &Daemon, w: &mason_engine::World) -> Vec<(String, String, String)> {
    let now = now_ms();
    let counts = known_red_counts(d, w, now);
    let owed = crate::suites::owed_reruns(d);
    let ledger = d.store.ledger().unwrap_or_default();
    let mut out = vec![];
    for (_, p) in d.projects() {
        let n = counts.get(&p.id).copied().unwrap_or(0);
        let max = known_red_max_of(d, &p.id);
        if n <= max {
            continue;
        }
        let open_fix = ledger
            .iter()
            .filter(|r| r.source == "base" && r.expires_at > now && r.project == p.id)
            .filter_map(|r| r.fix_task)
            .any(|n| {
                w.tasks.get(&TaskId(n)).is_some_and(|t| {
                    !matches!(t.state, State::Landed | State::Canceled | State::Failed)
                })
            });
        if open_fix || !owed_for_project(d, &p.id) {
            continue;
        }
        let oldest = owed.iter().find(|(_, s, t)| {
            ledger
                .iter()
                .any(|r| &r.suite == s && &r.test == t && r.project == p.id)
        });
        let named = oldest.map_or(String::new(), |(f, s, t)| {
            format!("; oldest: {s} {t}, fix #{f}")
        });
        out.push((
            format!("frozen-rerun:{}", p.id),
            "landing".to_string(),
            format!(
                "{}: frozen: {n} entries waiting on their re-runs (known_red_max = {max}); every fix task has landed or been canceled, so landing is not held{named}",
                p.id
            ),
        ));
    }
    out
}

/// A project's base is frozen: its post-land tier went red and only the fix task may land.
/// Names the reason, how long, and the fix task with its state; when that task has failed or
/// been canceled nothing will lift the freeze, so it says so and gives the commands.
fn freeze_alerts(d: &Daemon, w: &mason_engine::World) -> Vec<(String, String, String)> {
    let now = now_ms();
    d.store
        .freezes()
        .unwrap_or_default()
        .into_iter()
        .map(|f| {
            let mins = now.saturating_sub(f.since) / 60_000;
            let mut text = if f.source == "ci" {
                format!(
                    "{}: the base is red and names no failing test, so landing holds and only the fix may land ({}; held {mins} min)",
                    f.project, f.reason
                )
            } else {
                format!(
                    "{}: the base is frozen, only the fix may land ({}; frozen {mins} min)",
                    f.project, f.reason
                )
            };
            let fix = f.fix_task.and_then(|n| w.tasks.get(&TaskId(n)));
            match (f.fix_task, fix) {
                (Some(n), Some(t)) => {
                    text.push_str(&format!(
                        ". Fix task #{n} is {}",
                        format!("{:?}", t.state).to_lowercase()
                    ));
                    if matches!(t.state, State::Failed | State::Canceled) {
                        text.push_str(&format!(
                            ". The freeze will not lift by itself: run `mason task retry {n}`, \
                             or `mason task force {n}` to land past it"
                        ));
                    }
                }
                _ => text.push_str(
                    ". No fix task exists, so the freeze will not lift by itself: file one and \
                     `mason task force` it past the freeze",
                ),
            }
            (format!("frozen:{}", f.project), "landing".into(), text)
        })
        .collect()
}

/// The page for a landing that stays frozen: raised once a freeze is older than `delay_ms`
/// (`[notify] frozen_page_after_min`) and the recovery ladder has run out for its fix task, or no
/// fix task is moving. It names the freeze, the fix task, the last failure line and what the
/// ladder tried, and clears with the freeze. `now` is passed in.
pub fn frozen_page_alerts(
    d: &Daemon,
    w: &mason_engine::World,
    now: u64,
    delay_ms: u64,
) -> Vec<(String, String, String)> {
    let mut out = vec![];
    for f in d.store.freezes().unwrap_or_default() {
        let age = now.saturating_sub(f.since);
        if age <= delay_ms {
            continue;
        }
        let (spent, failure, tried) = crate::fallback::freeze_ladder(d, w, &f);
        if !spent {
            continue;
        }
        let fix = match f
            .fix_task
            .and_then(|n| w.tasks.get(&TaskId(n)).map(|t| (n, t)))
        {
            Some((n, t)) => format!(
                "fix task #{n} is {}",
                format!("{:?}", t.state).to_lowercase()
            ),
            None => "there is no fix task".to_string(),
        };
        out.push((
            format!("landing-frozen:{}", f.project),
            "landing_frozen".into(),
            format!(
                "{}: landing has been frozen for {} min ({}); {fix}; last failure: {}; the ladder tried: {tried}",
                f.project,
                age / 60_000,
                f.reason,
                failure.as_deref().unwrap_or("none recorded"),
            ),
        ));
    }
    out
}

/// Whether recovery is acting on the failed task `t` and nothing is yet for the owner: its latest
/// recovery row of this failure is `waiting` (an automatic retry), or `session` / `attached` with
/// a diagnosis running or held now, and no card or hand-off exists (task 2103).
fn recovery_in_progress(d: &Daemon, t: &Task) -> bool {
    let rows = d.store.recoveries(Some(t.id.0)).unwrap_or_default();
    let mine: Vec<_> = rows
        .iter()
        .filter(|r| r.failed_at == t.state_entered_at.0)
        .collect();
    let Some(last) = mine.last() else {
        return false;
    };
    if mine.iter().any(|r| r.decision == "handoff") || crate::diagnose::pending_for(d, t).is_some()
    {
        return false;
    }
    match last.decision.as_str() {
        "waiting" => last.why.contains("auto-retry"),
        "session" | "attached" => {
            crate::diagnose::running(d, t.id.0).is_some() || crate::diagcause::held(d, t.id.0)
        }
        _ => false,
    }
}

/// The words that link a failed task's alert to the decision card it holds, if any.
fn card_link(d: &Daemon, t: &Task) -> String {
    match crate::diagnose::pending_for(d, t) {
        Some(r) => format!(
            ". Decision card: diagnosis #{}; answer it on the task page or with `mason task answer {} <option>`",
            r.id, t.id.0
        ),
        None => String::new(),
    }
}

/// The kind of a task's circling alert: informational while a fresh-eyes repeat session runs or
/// has run for the red, `needs_you` when it handed the task to the owner or none ran (task 2103).
fn circling_kind(d: &Daemon, t: &Task, tests: &[String]) -> String {
    let handed_off = d
        .store
        .recoveries(Some(t.id.0))
        .unwrap_or_default()
        .iter()
        .any(|r| r.failed_at == t.state_entered_at.0 && r.decision == "handoff");
    let repeat = crate::diagnose::running(d, t.id.0).is_some()
        || crate::repeatred::ran_for(d, t.id, tests).is_some();
    if repeat && !handed_off {
        "notice".into()
    } else {
        "needs_you".into()
    }
}

/// The conditions that are true right now, as `(key, kind, text)`. An alert
/// exists exactly as long as its condition does.
pub fn alerts_now(d: &Daemon) -> Vec<(String, String, String)> {
    let mut out = vec![];
    let Ok(w) = d.world() else { return out };
    let (bursts, in_outage) = crate::autoretry::burst_alerts(d, &w);
    let answered = crate::deferred::waits(d, &w);
    let joins = crate::questiononce::joins(d);
    for t in w.tasks.values() {
        match t.state {
            // Answered, and waiting for another task (task 4302): nothing for the owner to do.
            State::NeedsAttention | State::Failed if answered.contains_key(&t.id.0) => {}
            // Its question is on another task's card, which alerts for both (#5060).
            State::NeedsAttention if joins.iter().any(|j| j.task == t.id.0) => {}
            // An explorer's close nobody needs to answer: its window closes it (`closer.rs`).
            State::NeedsAttention if crate::closer::quiet(d, t) => {}
            State::NeedsAttention => {
                let mut ask = card_of(d, t).map_or_else(String::new, |(c, _)| c.ask);
                let others: Vec<u64> = joins
                    .iter()
                    .filter(|j| j.primary == t.id.0)
                    .map(|j| j.task)
                    .collect();
                if !others.is_empty() {
                    let others = crate::questiononce::numbers(&others);
                    ask = format!("{ask} (also asked by {others})");
                }
                out.push((
                    format!("question:{}", t.id.0),
                    "needs_you".into(),
                    format!("Task #{} needs a decision: {ask}", t.id.0),
                ));
            }
            // Waiting for the owner's approval is a wait for a yes or no, not for an answer;
            // the alert is the same kind so it routes the same, and `notify` words it apart.
            State::Proposed => out.push((
                format!("proposed:{}", t.id.0),
                "needs_you".into(),
                format!("Task #{} is proposed and waits for your approval", t.id.0),
            )),
            // A failure outside the code that the daemon is about to retry is not news yet; a
            // third one in the window (no retry left) is, and raises this as usual (s247).
            State::Failed if crate::autoretry::pending(d, t) => {}
            // During a network outage the one outage entry names it (#1185).
            State::Failed if in_outage.contains(&t.id.0) => {}
            // Recovery is already acting on it (a diagnosis runs, or an automatic step waits):
            // the alert comes when there is a card or a hand-off for the owner (task 2103).
            State::Failed if recovery_in_progress(d, t) => {}
            State::Failed => out.push((
                format!("failed:{}", t.id.0),
                "failed".into(),
                format!(
                    "Task #{} failed: {}{}",
                    t.id.0,
                    t.failure.as_deref().unwrap_or("no reason recorded"),
                    card_link(d, t)
                ),
            )),
            _ => {}
        }
        if t.state != State::Proposed
            && t.activity == Activity::Waiting(WaitReason::On(mason_core::APPROVAL_WAIT.into()))
        {
            out.push((
                format!("approval:{}", t.id.0),
                "needs_you".into(),
                if crate::selfguard::waits_on_workflows(d, t) {
                    format!(
                        "Task #{} waits for your approval of its workflow edit: {}",
                        t.id.0,
                        crate::selfguard::workflow_wait_lines(d, t).join("; ")
                    )
                } else {
                    format!("Task #{} waits for your approval", t.id.0)
                },
            ));
        }
        if let Some((done, total, rows)) = crate::views::owner_action_open(d, &w, t) {
            let next = rows
                .iter()
                .find(|r| !matches!(r.status, "present" | "ticked"))
                .map_or("", |r| r.item.name.as_str());
            out.push((
                format!("owner_action:{}", t.id.0),
                "needs_you".into(),
                format!(
                    "Task #{} waits for you: {} of {} steps left, next {}",
                    t.id.0,
                    total - done,
                    total,
                    next
                ),
            ));
        }
        if t.state == State::Developing {
            if let Some(c) = crate::circling::of_task(d, t.id) {
                out.push((
                    format!("circling:{}", t.id.0),
                    circling_kind(d, t, &c.tests),
                    crate::circling::text(d, t.id, &c, crate::daemon::now_ms()),
                ));
            }
        }
        if let Some(text) = crate::blockers::alert_text(&w, t, &answered) {
            // One per task, from the world as it is: it clears when the task is released
            // or the blocker is revived or retried.
            out.push((format!("held-blocker:{}", t.id.0), "blocked".into(), text));
        }
        if let Activity::Waiting(WaitReason::On(why)) = &t.activity {
            if why.starts_with("environment problem") {
                out.push((
                    format!("environment:{}", t.id.0),
                    "environment".into(),
                    format!("Task #{}: {why}", t.id.0),
                ));
            }
        }
    }
    if let Some(text) = crate::suites::stuck_debts_text(d) {
        out.push(("debts-stuck".into(), "notice".into(), text));
    }
    out.extend(crate::diagnose::alerts(d));
    out.extend(crate::plugins::approval_alerts(d));
    out.extend(crate::redwatch::alerts(d));
    out.extend(crate::agentbin::alerts(d));
    out.extend(crate::notices::alerts(d));
    out.extend(crate::testing_pause::alerts(d));
    out.extend(crate::testing_pause_suggest::alerts(d));
    out.extend(crate::ci_schedule::cut_off_alerts(d));
    out.extend(crate::ci_rerun::alerts(d));
    out.extend(crate::command_schedule::alerts(d));
    out.extend(crate::introspect::alerts(d));
    out.extend(silent_alerts(d));
    out.extend(crate::basecheck::filer_alerts(d));
    out.extend(bursts);
    crate::views::Ctx::new(d, &w).sweep_stuck();
    out.extend(d.landing().attention());
    out.extend(freeze_alerts(d, &w));
    if d.store.freezes().is_ok_and(|f| !f.is_empty()) {
        let delay = crate::notify::load(d)
            .map_or(crate::notify::DEFAULT_FROZEN_PAGE_MIN * 60_000, |s| {
                s.frozen_page_ms
            });
        out.extend(frozen_page_alerts(d, &w, now_ms(), delay));
    }
    out.extend(ceiling_alerts(d, &w));
    out.extend(wait_alerts(d));
    out.extend(
        d.broker
            .deadlock_alerts()
            .into_iter()
            .map(|(resource, text)| (format!("deadlock:{resource}"), "stalled".into(), text)),
    );
    if let Some((ms, source)) = d.broker.cpu_missing_ms() {
        out.push((
            "cpu-reading".into(),
            "environment".into(),
            format!(
                "The CPU reading has been missing for {} seconds; compiles are gated on {source} meanwhile",
                ms / 1000
            ),
        ));
    }
    if let Some(text) = d.exit_numbers_warning() {
        out.push(("numbers".into(), "numbers".into(), text));
    }
    out.extend(disk_alert(d, &w));
    out.extend(policy_hold_alert(
        d.broker.policy_hold(),
        now_ms(),
        POLICY_HOLD_ALERT_MS,
    ));
    out.extend(ledger_alerts(d, &w, now_ms()));
    out.extend(bug_alerts(
        &d.store
            .bugs_since(now_ms().saturating_sub(BUG_WINDOW_MS))
            .unwrap_or_default(),
        now_ms(),
    ));
    out.extend(stall_alert(d.last_big_stall(), now_ms()));
    out.extend(crate::remote::gha_drift_alert());
    out.extend(crate::remote::gha_holder_alert());
    let threshold = d.cfg.launch_frozen.as_millis() as u64;
    if d.cfg.launch_frozen_alert {
        out.extend(launch_frozen_alert(
            &mason_step_host::launcher::launching_under(&d.cfg.hosts_dir()),
            now_ms(),
            threshold,
            syspolicyd_running,
        ));
    }
    out.extend(host_loss_alerts(
        &d.store
            .host_losses_since(now_ms().saturating_sub(HOST_LOSS_ALERT_MS))
            .unwrap_or_default(),
    ));
    out.extend(crate::downtime::alerts(d));
    out.extend(crate::clock::alerts(d));
    out.extend(crate::announce::alerts(d));
    out.extend(crate::covmap::alerts(d));
    out.extend(crate::exitcov_job::alerts(d));
    out.extend(crate::update_plan::alerts(d));
    if let Some(text) = crate::update::Runtimes::new(&d.cfg.data_dir).alert() {
        out.push(("runtime".into(), "runtime".into(), text));
    }
    for (pid, p) in &d.projects() {
        if let Some(problems) = d.definition_error(*pid) {
            out.push((
                format!("definition:{}", p.id),
                "definition".into(),
                format!(
                    "{}: the definition is refused and the last good one is running ({})",
                    p.id,
                    problems.first().cloned().unwrap_or_default()
                ),
            ));
        }
    }
    out.extend(fetch_alerts(d));
    out.extend(crate::ssh_keys::alerts(d));
    out.extend(crate::nodes::alerts(d));
    out.extend(crate::nodewait::toolchain_alerts(d));
    out.extend(git_stuck_alert(d));
    out.extend(stalled_alert(d, &w));
    for p in d.store.pauses(now_ms()).unwrap_or_default() {
        let scope = if p.project.is_empty() {
            "everything"
        } else {
            &p.project
        };
        out.push((
            format!("paused:{}:{}", p.project, p.mode),
            "paused".into(),
            format!("Paused ({}) for {scope} by {}", p.mode, p.owner),
        ));
    }
    out.extend(crate::shed::alerts(d));
    out.extend(crate::memguard::alerts(d));
    out.extend(crate::policyd::alerts());
    // A provider event is one item, whatever number of tasks wait on it.
    out.extend(crate::holds::alerts(d));
    // Git started or HTTP requested more often than the budget allows (task 3298).
    out.extend(crate::repo_state::alerts(d));
    // A debt is owed once a run has tried it and its suite was still red (s393).
    let owed = d
        .store
        .debts(None, true)
        .unwrap_or_default()
        .iter()
        .filter(|x| x.tried_at > 0)
        .count();
    if owed > 0 {
        out.push((
            "debts".into(),
            "debt".into(),
            format!("{owed} skipped check(s) still red when run"),
        ));
    }
    out
}

/// `fetch:<project>`: the project's fetches have been failing for `fetch_alert_after`. Reads only the
/// failure record; touches no git.
fn fetch_alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let now = now_ms();
    let limit = d.cfg.fetch_alert_after.as_millis() as u64;
    d.fetch_failing()
        .into_iter()
        .filter_map(|(pid, since, err)| {
            let age = now.saturating_sub(since);
            if age < limit {
                return None;
            }
            let p = d.project(pid)?;
            // A refused SSH key has its own, earlier alert (`ssh-refused:`).
            if crate::ssh_keys::ssh_refusal(&err).is_some() {
                return None;
            }
            // A refusal of credentials has one alert and one fix, whether a push or a fetch met it.
            if let Some(a) = mason_landing::git::auth_failure(&err) {
                if crate::ssh_keys::held(d, &p.id) {
                    return None; // the hold's alert says it
                }
                return Some((
                    crate::ssh_keys::alert_key(&p.id),
                    "tracker".into(),
                    crate::ssh_keys::alert_text(d, &p.id, a.seen_as.as_deref(), false),
                ));
            }
            let first = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("no error text");
            Some((
                format!("fetch:{}", p.id),
                "tracker".into(),
                format!(
                    "{}: git fetch has been failing for {}: {first}. Tasks are working from the base as it was {} ago",
                    p.id,
                    span_text(age),
                    span_text(age)
                ),
            ))
        })
        .collect()
}

/// The definitions thread (watch, fetch, admit) has not finished a pass for too long: git or the
/// repository lock is stuck. Reads an atomic and the lock labels; never waits on git or a repository
/// lock itself.
fn git_stuck_alert(d: &Daemon) -> Option<(String, String, String)> {
    let now = now_ms();
    let ended = d
        .defs_pass_ended_ms
        .load(std::sync::atomic::Ordering::SeqCst);
    let limit = (d.cfg.stuck_after + d.cfg.reload_interval).as_millis() as u64;
    let age = now.saturating_sub(ended);
    if age <= limit {
        return None;
    }
    let mut text = format!(
        "Git work is stuck: the last pass over the repositories ended {} ago",
        span_text(age)
    );
    if let Some((label, since)) = d.repo_lock_holders().into_iter().min_by_key(|h| h.1) {
        text.push_str(&format!(
            "; the repository lock has been held by {label} for {}",
            span_text(now.saturating_sub(since))
        ));
    }
    Some(("git-stuck".into(), "git_stuck".into(), text))
}

/// The pipeline as a whole has stopped getting anywhere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stall {
    /// How long nothing has moved: no event appended and no step output.
    pub quiet_ms: u64,
    /// The tasks that are outstanding and could be moving.
    pub tasks: Vec<TaskId>,
}

/// Is this task work the pipeline owes, as opposed to something waiting on a person, a blocker, a
/// pause or a clock?
fn outstanding(t: &Task, now_ms: u64) -> bool {
    if matches!(
        t.state,
        State::Proposed | State::Deferred | State::NeedsAttention | State::Failed
    ) || t.state.is_terminal()
    {
        return false;
    }
    match &t.activity {
        Activity::Idle | Activity::Held(_) | Activity::Paused => false,
        Activity::Waiting(WaitReason::Owner) => false,
        Activity::Waiting(WaitReason::NotBefore(at)) => at.0 <= now_ms,
        Activity::Waiting(_) | Activity::Running => true,
    }
}

/// Decide whether the pipeline is stalled: some task is outstanding, and neither an event
/// (`last_event_ms`, 0 if there is none) nor any running step's output (`outputs`) is newer than
/// `stall_after_ms` ago. `stall_after_ms == 0` is off. Pure: the clock is an argument.
pub fn stall_check(
    tasks: &[&Task],
    last_event_ms: u64,
    outputs: &[u64],
    now_ms: u64,
    stall_after_ms: u64,
) -> Option<Stall> {
    if stall_after_ms == 0 || last_event_ms == 0 {
        return None;
    }
    let owed: Vec<TaskId> = tasks
        .iter()
        .filter(|t| outstanding(t, now_ms))
        .map(|t| t.id)
        .collect();
    if owed.is_empty() {
        return None;
    }
    let last = outputs.iter().copied().fold(last_event_ms, u64::max);
    let quiet_ms = now_ms.saturating_sub(last);
    (quiet_ms >= stall_after_ms).then_some(Stall {
        quiet_ms,
        tasks: owed,
    })
}

/// The words for a stall: how long, how many tasks, and the reasons already known.
pub fn stall_text(s: &Stall, reasons: &[String]) -> String {
    let n = s.tasks.len();
    let mut text = format!(
        "The pipeline has stopped moving: no event or step output for {}, with {n} task{} unfinished",
        span_text(s.quiet_ms),
        if n == 1 { "" } else { "s" }
    );
    if reasons.is_empty() {
        text.push_str(". Nothing known explains it; look at what is running");
    } else {
        text.push_str(&format!(". Likely: {}", reasons.join("; ")));
    }
    text
}

/// `stalled`: raised from the event log's last timestamp, the live progress records, the task
/// list and the scheduler's own answers. It touches no git and no repository lock.
fn stalled_alert(d: &Daemon, w: &mason_engine::World) -> Option<(String, String, String)> {
    let after = crate::notify::load(d).unwrap_or_default().stall_ms;
    if after == 0 {
        return None;
    }
    let last = d.store.last_seq().ok().filter(|s| *s > 0)?;
    let last_event = d
        .store
        .read_since(last - 1, 1)
        .ok()?
        .into_iter()
        .next()?
        .event
        .at
        .0;
    // A task waiting for its agent CLI has its own notice (s1287).
    let tasks: Vec<&Task> = w
        .tasks
        .values()
        .filter(|t| !crate::agentbin::is_waiting(d, t))
        .collect();
    let stall = stall_check(
        &tasks,
        last_event,
        &d.progress_last_outputs(),
        now_ms(),
        after,
    )?;
    let mut reasons: Vec<String> = vec![];
    if let Some((_, _, text)) = disk_alert(d, w) {
        reasons.push(text);
    }
    let now = now_ms();
    for h in d.store.account_holds().unwrap_or_default() {
        if h.until_ms.is_some_and(|u| u <= now) {
            continue;
        }
        reasons.push(format!(
            "{}: {}",
            h.account,
            crate::holds::describe(&h, now)
        ));
    }
    // A promoting batch re-checking after develop moved is working, on GitHub (#2183).
    reasons.extend(crate::batch_progress::stall_reasons(now));
    let snap = d.broker.snapshot();
    let mut waits: Vec<String> = snap["waiting"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x["explain"].as_str())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    waits.sort();
    waits.dedup();
    reasons.extend(waits.into_iter().take(3));
    Some((
        "stalled".into(),
        "stalled".into(),
        stall_text(&stall, &reasons),
    ))
}

fn span_text(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 120 {
        format!("{} minutes", s / 60)
    } else {
        format!("{s} seconds")
    }
}

/// The command to copy for each alert that has one, by key.
pub fn alert_commands(d: &Daemon) -> Vec<(String, String)> {
    crate::nodes::alert_commands(d)
}

/// Raise new alerts and clear the ones whose condition is gone.
pub fn sync_alerts(d: &Daemon) -> (Vec<String>, Vec<String>) {
    // One at a time: two callers (the watcher and a request for the list) that each work out what
    // is true and then write it can cross, and the older answer would clear an alert the newer one
    // had just raised, to be raised again as "new".
    let _one = d.notify.syncing.lock().unwrap_or_else(|e| e.into_inner());
    crate::notify::sync_table(d, &alerts_now(d))
}

// ---- the metric ------------------------------------------------------------

/// Interventions per landed task: how much the pipeline needs you.
/// `since_ms` limits the window (0: everything). Only a person's actions count;
/// the pipeline acknowledging an answer it already had does not, and neither
/// does an answer refused for coming from someone else.
pub fn metrics(d: &Daemon, since_ms: u64) -> Value {
    let rows = d.store.interventions(since_ms).unwrap_or_default();
    let counted: Vec<_> = rows
        .iter()
        .filter(|r| r.who != "pipeline" && r.kind != "refused_answer")
        .collect();
    let landed = d
        .world()
        .map(|w| w.tasks.values().filter(|t| t.landed.is_some()).count())
        .unwrap_or(0);
    let mut by_kind = serde_json::Map::new();
    for r in &counted {
        let n = by_kind.get(&r.kind).and_then(Value::as_u64).unwrap_or(0);
        by_kind.insert(r.kind.clone(), json!(n + 1));
    }
    let idle: u64 = d.projects().keys().map(|p| d.landing().idle_ms(*p)).sum();
    json!({
        "queue_idle_ms": idle,
        "interventions": counted.len(),
        "landed": landed,
        "per_landed": if landed == 0 { Value::Null } else { json!(counted.len() as f64 / landed as f64) },
        "by_kind": by_kind,
        "refused_answers": rows.iter().filter(|r| r.kind == "refused_answer").count(),
        "acknowledged": rows.iter().filter(|r| r.kind == "acknowledged").count(),
    })
}

// ---- open session ----------------------------------------------------------

/// What `mason task open` needs: the worktree, the agent's session if there is
/// one, and whether the step is idle (so resuming it cannot collide with a
/// running agent).
pub fn session_for(d: &Daemon, task: TaskId) -> Result<Value, String> {
    let w = d.world().map_err(|e| e.to_string())?;
    let t = w.tasks.get(&task).ok_or("no such task")?;
    let p = d.project(t.project).ok_or("no such project")?;
    let mut hosts: Vec<_> = crate::hostarchive::task_hosts(&d.cfg, task.0)
        .into_iter()
        .filter_map(|h| {
            crate::sweep::parse_host_id(&h.info.id)
                .filter(|(tk, _)| *tk == task.0)
                .filter(|_| {
                    !h.info.id.ends_with("-test")
                        && !h.info.id.ends_with("-cmd")
                        && !h.info.id.contains("-check")
                        && !h.info.id.contains("-u-")
                        && !h.info.id.contains("-r-")
                        && !h.info.id.contains("-b-")
                })
                .map(|(_, r)| (r, h))
        })
        .collect();
    hosts.sort_by_key(|(r, _)| *r);
    // The account the task's sessions use, which a move may have changed from the project's.
    let account = d.account_of_task(t);
    let acct = d.accounts.iter().find(|a| a.name == account);
    let agent_provider = acct.map_or_else(|| p.agent().provider, |a| a.adapter);
    let desc = crate::adapter_registry::desc(agent_provider);
    // The newest run of this provider: another's parser finds no id in the journal.
    let session = hosts.iter().rev().find_map(|(_, h)| {
        let raw = std::fs::read_to_string(h.info.dir.join("journal")).ok()?;
        mason_adapters::claude::session_id_in(desc.dialect, &raw)
    });
    let running = w.open_run(task).is_some_and(|r| d.has_job(r));
    let provider = desc.name;
    // The binary a step would start: one borrowed from another project, else the project's own.
    let bin = crate::agentbin::borrowed(d, t.project, agent_provider).or_else(|| (desc.bin)(p));
    let bin = bin.unwrap_or_else(|| std::path::PathBuf::from(provider));
    let argv = resume_argv(provider, &bin.display().to_string(), session.as_deref());
    let missing = acct.map_or_else(Vec::new, |a| unset_environment(p, a));
    Ok(json!({
        "worktree": p.worktree(&d.cfg, task.0).display().to_string(),
        "branch": p.branch(task.0),
        "session": session,
        "idle": !running,
        "provider": provider,
        "bin": bin.display().to_string(),
        // The exact command to run in the worktree: a resume when there is a
        // session id, else a fresh session of the same provider.
        "argv": argv,
        // What a step's environment has that the owner's shell may not: names only.
        "missing": missing,
        "claude": p.claude_bin.as_ref().map(|b| b.display().to_string()),
    }))
}

/// What a session of this account is started with that `argv` run by hand lacks. It names
/// variables and files and never their values, which may be secrets.
fn unset_environment(p: &crate::config::ProjectCfg, a: &crate::providers::Account) -> Vec<String> {
    let desc = crate::adapter_registry::desc(a.adapter);
    let (env_file, api_key_only) = a.session_env();
    let mut out = vec![];
    if let Some(f) = env_file {
        out.push(format!("the lines of {}", f.display()));
    }
    if api_key_only {
        out.push("ANTHROPIC_API_KEY".to_string());
    }
    if a.endpoint.is_some() || a.node.is_some() {
        out.push(desc.endpoint_env.to_string());
    }
    // Where the CLI keeps its sessions, when the project moves it.
    let home = match desc.name {
        "claude" => "CLAUDE_CONFIG_DIR",
        "codex" => "CODEX_HOME",
        _ => "",
    };
    if p.agent_env.iter().any(|(k, _)| k == home) {
        out.push(home.to_string());
    }
    out
}

/// The command that resumes `session` (or starts a fresh session when none) for a provider.
pub fn resume_argv(provider: &str, bin: &str, session: Option<&str>) -> Vec<String> {
    let mut v = vec![bin.to_string()];
    if let Some(sid) = session {
        match provider {
            "codex" => v.extend(["resume".into(), sid.into()]),
            _ => v.extend(["--resume".into(), sid.into()]),
        }
    }
    v
}

#[cfg(test)]
mod launch_frozen_tests {
    use super::*;

    #[test]
    fn waive_labels() {
        for l in [
            "Waive",
            "waive",
            "Waive: why",
            "Waive - x",
            "Waive — x",
            "Waive (x)",
            "Choose: Waive: x",
        ] {
            assert!(is_waive_label(l), "{l}");
        }
        for l in [
            "Do not waive",
            "Don't waive",
            "Waiver",
            "Waived",
            "Do not waive; drop the change",
            "",
        ] {
            assert!(!is_waive_label(l), "{l}");
        }
    }
    use mason_step_host::launcher::Launching;

    fn l(id: &str, since_ms: u64) -> Launching {
        Launching {
            id: id.into(),
            since_ms,
        }
    }

    #[test]
    fn nothing_waiting_longer_than_the_threshold_raises_nothing() {
        assert!(launch_frozen_alert(&[], 1_000_000, 120_000, || panic!("asked")).is_none());
        let fresh = [l("t1r1-a", 950_000)];
        assert!(launch_frozen_alert(&fresh, 1_000_000, 120_000, || panic!("asked")).is_none());
    }

    #[test]
    fn old_launches_are_counted_with_the_longest_and_their_tasks() {
        let list = [
            l("t4r1-a", 700_000),
            l("t9r2-b", 600_000),
            l("t5r1-c", 990_000),
        ];
        let (key, kind, text) =
            launch_frozen_alert(&list, 1_000_000, 120_000, || Some(false)).unwrap();
        assert_eq!(
            (key.as_str(), kind.as_str()),
            ("launch-frozen", "environment")
        );
        assert!(text.starts_with("2 step host launch(es) frozen"), "{text}");
        assert!(text.contains("#4, #9") && !text.contains("#5"), "{text}");
        assert!(text.contains("longest has waited 400s"), "{text}");
        assert!(text.contains("syspolicyd is NOT running"), "{text}");
    }

    #[test]
    fn syspolicyd_running_and_unknown() {
        let list = [l("t4r1-a", 0)];
        let t = launch_frozen_alert(&list, 1_000_000, 120_000, || Some(true))
            .unwrap()
            .2;
        assert!(t.contains("syspolicyd is running"), "{t}");
        let t = launch_frozen_alert(&list, 1_000_000, 120_000, || None)
            .unwrap()
            .2;
        assert!(!t.contains("syspolicyd"), "{t}");
    }

    #[test]
    fn a_syspolicyd_hold_alerts_once_it_lasts_the_threshold() {
        let t = POLICY_HOLD_ALERT_MS;
        assert!(policy_hold_alert(None, 10 * t, t).is_none(), "no gate");
        assert!(policy_hold_alert(Some((20, 300, None)), 10 * t, t).is_none());
        assert!(policy_hold_alert(Some((640, 300, Some(1000))), 1000 + t - 1, t).is_none());
        let (key, kind, text) =
            policy_hold_alert(Some((640, 300, Some(1000))), 1000 + t, t).unwrap();
        assert_eq!((key.as_str(), kind.as_str()), ("syspolicyd", "environment"));
        assert!(
            text.contains("640%") && text.contains("limit 300%") && text.contains("30 minutes"),
            "{text}"
        );
    }

    #[test]
    fn task_from_host_id() {
        assert_eq!(launch_task("t12r3-test"), Some(12));
        assert_eq!(launch_task("other"), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn a_yes_waive_all_label_on_a_weakening_card_records_the_waiver() {
        for l in [
            "Yes, waive all: every removal has a replacement holding every case",
            "Waive: all",
            "Choose: Yes, waive all",
            "Yes — waive these removals",
        ] {
            assert!(is_weakening_waive_pick(l), "{l}");
        }
    }

    #[test]
    fn a_no_option_mentioning_waive_is_not_a_waiver() {
        for l in [
            "No, do not waive",
            "No: don't waive; add the missing test",
            "Don't waive",
            "Never waive this",
            "Do not waive; drop the change",
            "Waived earlier",
            "Add a replacement test",
            "",
        ] {
            assert!(!is_weakening_waive_pick(l), "{l}");
        }
    }

    #[test]
    fn a_weakening_answer_that_waives_nothing_says_so() {
        let t = not_a_waiver_text(TaskId(2902), Some("No, do not waive"));
        assert!(
            t.contains("your answer on #2902 was not taken as a waiver"),
            "{t}"
        );
        assert!(t.contains("Nothing was waived"), "{t}");
        let t = not_a_waiver_text(TaskId(7), None);
        assert!(t.contains("#7 was not taken as a waiver"), "{t}");
    }

    fn task(id: u64, state: State, activity: Activity) -> Task {
        Task {
            approved_text: None,
            id: TaskId(id),
            project: ProjectId(1),
            title: String::new(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            enqueued_at: Timestamp(0),
            state_entered_at: Timestamp(0),
            state,
            activity,
            landed: None,
            explored: false,
            blockers: BTreeSet::new(),
            needed: BTreeSet::new(),
            not_before: None,
            paused: false,
            failures: 0,
            attempts: BTreeMap::new(),
            decision: None,
            cancel_keeps_branch: false,
            failure: None,
            failure_class: None,
            failure_cause: None,
            def: String::new(),
            step: String::new(),
            step_attempts: BTreeMap::new(),
            route: None,
            explore_returns: 0,
            approved: false,
            force_explore: false,
            refine: None,
            split_into: vec![],
            started_at: None,
            state_log: vec![],
        }
    }

    const MIN: u64 = 60_000;
    const NOW: u64 = 100 * MIN;

    fn check(tasks: &[Task], last_event: u64, outputs: &[u64], after: u64) -> Option<Stall> {
        let refs: Vec<&Task> = tasks.iter().collect();
        stall_check(&refs, last_event, outputs, NOW, after)
    }

    #[test]
    fn quiet_with_work_outstanding_is_a_stall() {
        let t = [
            task(1, State::Developing, Activity::Running),
            task(2, State::Queued, Activity::Waiting(WaitReason::Slot)),
        ];
        let s = check(&t, NOW - 40 * MIN, &[], 30 * MIN).unwrap();
        assert_eq!(s.quiet_ms, 40 * MIN);
        assert_eq!(s.tasks, vec![TaskId(1), TaskId(2)]);
        let text = stall_text(&s, &["disk has 12 GB free".into()]);
        assert!(
            text.contains("40 minutes") && text.contains("2 tasks"),
            "{text}"
        );
        assert!(text.contains("disk has 12 GB free"), "{text}");
    }

    #[test]
    fn recent_event_or_off_is_no_stall() {
        let t = [task(1, State::Developing, Activity::Running)];
        assert!(check(&t, NOW - 29 * MIN, &[], 30 * MIN).is_none());
        assert!(check(&t, NOW - 29 * MIN, &[], 0).is_none());
        assert!(check(&t, NOW - 90 * MIN, &[], 0).is_none());
        assert!(
            check(&t, 0, &[], 30 * MIN).is_none(),
            "no log, nothing to compare"
        );
    }

    #[test]
    fn an_answered_poll_of_a_remote_run_is_activity_and_an_old_one_is_not() {
        // A landing record out on GitHub: no output here, started long ago (#2183).
        let t = [task(1, State::Landing, Activity::Running)];
        let p = mason_core::progress::Progress::new(7, "land", NOW - 90 * MIN);
        let polled = |at: u64| [crate::progress::last_activity(&p, at)];
        assert!(check(&t, NOW - 90 * MIN, &polled(NOW - MIN), 30 * MIN).is_none());
        let s = check(&t, NOW - 90 * MIN, &polled(NOW - 40 * MIN), 30 * MIN).unwrap();
        assert_eq!(s.quiet_ms, 40 * MIN);
        // Never polled: its start is all there is.
        assert!(check(&t, NOW - 90 * MIN, &polled(0), 30 * MIN).is_some());
    }

    #[test]
    fn output_still_arriving_is_no_stall() {
        let t = [task(1, State::Developing, Activity::Running)];
        assert!(check(&t, NOW - 90 * MIN, &[NOW - 90 * MIN, NOW - MIN], 30 * MIN).is_none());
        assert!(check(&t, NOW - 90 * MIN, &[NOW - 80 * MIN], 30 * MIN).is_some());
    }

    #[test]
    fn only_tasks_waiting_on_someone_else_is_no_stall() {
        let t = [
            task(
                1,
                State::NeedsAttention,
                Activity::Waiting(WaitReason::Owner),
            ),
            task(
                2,
                State::Queued,
                Activity::Held(BTreeSet::from([TaskId(1)])),
            ),
            task(3, State::Proposed, Activity::Idle),
            task(4, State::Queued, Activity::Paused),
            task(5, State::Failed, Activity::Idle),
            task(6, State::Landed, Activity::Idle),
            task(
                7,
                State::Queued,
                Activity::Waiting(WaitReason::NotBefore(Timestamp(NOW + MIN))),
            ),
        ];
        assert!(check(&t, NOW - 90 * MIN, &[], 30 * MIN).is_none());
        let mut more = t.to_vec();
        more.push(task(
            8,
            State::Testing,
            Activity::Waiting(WaitReason::On("compile slot".into())),
        ));
        let s = check(&more, NOW - 90 * MIN, &[], 30 * MIN).unwrap();
        assert_eq!(s.tasks, vec![TaskId(8)]);
    }
}

#[cfg(test)]
mod reask_tests {
    use super::*;

    #[test]
    fn acknowledgements_do_not_nest() {
        let once = format!("{ACK_PREFIX}{ACK_PREFIX}One hour");
        assert_eq!(strip_ack(&once), "One hour");
    }

    #[test]
    fn a_prompt_includes_at_most_the_cap_of_a_huge_decisions_file() {
        let big = "x".repeat(1024 * 1024);
        let t = trim_decisions(&big);
        assert!(t.len() < DECISIONS_PROMPT_MAX + 200);
        assert!(t.starts_with("(older decisions were trimmed"));
        assert_eq!(trim_decisions("small"), "small");
    }
}
