// SPDX-License-Identifier: GPL-3.0-or-later

//! A diagnosis for a failed task (s250, decision 0245; s1048, decision 1041).
//!
//! When a task enters Failed, one read-only agent session (tier `light`) looks at it in the task's
//! worktree: the title and body, the plan, why it failed and what each round was told, what earlier
//! rounds tried and gave up, the tails of the last test logs and `git diff <base>...HEAD --stat`.
//! It ends with one call, `submit_diagnosis`: a decision card of 2 to 4 options, exactly one
//! recommended, each with an action the owner's choice carries out:
//!
//! * `retry`: run again from a step, with a note the next round's prompt shows once;
//! * `explore`: the plan does not hold, back to exploring with the reason;
//! * `close`: already done or a duplicate, with evidence;
//! * `cancel`.
//!
//! The card is stored on the diagnosis row (`card`, with each option's action next to it). The
//! **recommended** option's `retry` is applied by itself when the failure was not the code (any
//! project), or when the diagnosis says no code change is needed, at most once per task per day.
//! Everything else waits as a pending card. A failed task cannot hold a question in the engine, so
//! the card is not a `QuestionAsked`: while the failure it speaks of lasts, it is served as the
//! task's card ([`pending_card`]) and answered like any other (`attention::answer_with`, s1116):
//! an option carries out its action, and other words are a retry with them. `mason task diagnosis`
//! still applies the recommended option or dismisses the card.
//!
//! Budget: one diagnosis per entry into Failed (`state_entered_at`), at most [`MAX_PER_TASK`] per
//! task, a session without a verdict counted (one that could not start is not, s1287). The owner may ask for one on a failed task
//! (`POST /v1/tasks/{id}/diagnose`) within the same budget. Rows of the older single-verdict
//! shape stay readable.

use crate::attention::Actor;
use crate::contract_token::ServeSession;
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::card::{Card, OPTION_MAX, WHY_MAX};
use mason_adapter_api::contract::{ContractHandle, NoChecks};
use mason_adapter_api::{SessionSpec, StepKind};
use mason_adapters::runner::{RunnerConfig, StepEnd, StepRunner};
use mason_core::*;
use mason_store::DiagnosisRow;
use serde_json::{json, Value};
use std::sync::Arc;

/// Sessions per task, ever (one per failure, so a task that fails again after the owner acted on a
/// diagnosis gets a new one).
pub const MAX_PER_TASK: usize = 6;
/// A self project's automatic retry, at most once per task in this long.
pub const AUTO_WINDOW_MS: u64 = 86_400_000;

/// What to do with a submitted diagnosis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Apply it now (the self project's retry, within its daily limit).
    Apply,
    /// Wait for the owner to apply or dismiss it.
    Card,
}

/// What `decide` looks at.
#[derive(Clone, Copy, Debug)]
pub struct Facts<'a> {
    /// The project is MASON's own (`[self]`).
    pub is_self: bool,
    /// The task's failure class.
    pub class: FailClass,
    pub verdict: &'a str,
    /// The diagnosis says the code needs no change (`no_code_change`).
    pub no_code_change: bool,
    /// An automatic retry of this task was applied within a day.
    pub applied_recently: bool,
    /// The automatic retry loop already has a retry coming for this failure (`autoretry::pending`).
    pub auto_retry_pending: bool,
    /// The owner made the call that failed the task (a rejected approval): a card only, never an
    /// automatic action (task 1111).
    pub card_only: bool,
    /// A `repair` was already made for a failure with this signature: it may not repair again.
    pub repaired_before: bool,
    /// The cause is a red base and the recommended option only files a fix and waits for it
    /// (`file_task`, `wait_for`): safe to apply without asking (task 1713, second stage on).
    pub red_base_safe: bool,
    /// A `retry` was already applied by itself for a failure of this task with this signature
    /// (task 2096): the first is the diagnosis' to make, a second goes to the owner.
    pub signature_retried: bool,
}

/// Who acts on the recommended option of a submission (`Mason` when it has none).
pub fn recommended_who(a: &Value) -> mason_adapter_api::card::Who {
    let Some(o) = a["options"]
        .as_array()
        .and_then(|l| l.iter().find(|o| o["recommended"].as_bool() == Some(true)))
    else {
        return Default::default();
    };
    let names: Vec<String> = match o["actions"].as_array() {
        Some(l) => l
            .iter()
            .filter_map(|x| x["action"].as_str().map(String::from))
            .collect(),
        None => o["action"].as_str().map(String::from).into_iter().collect(),
    };
    let has_steps = o["owner_steps"].as_array().is_some_and(|l| !l.is_empty());
    mason_adapter_api::card::option_who(has_steps, &names)
}

/// Only a `retry` is applied by itself, and then only when the failure was not the task's code
/// (any project), or when it was and the diagnosis says no code change is needed, once per task
/// per day, or when it was and no retry was applied for this failure signature yet (task 2096). Everything else is a card.
pub fn decide(f: Facts) -> Action {
    if f.card_only {
        return Action::Card;
    }
    // The recovery session's own fixes (task 1111): a repair of the task's branch, once per
    // signature, and the health actions aimed at this one task.
    if f.red_base_safe {
        return Action::Apply;
    }
    match f.verdict {
        "repair" => {
            return if f.repaired_before {
                Action::Card
            } else {
                Action::Apply
            }
        }
        "unblock" | "release_holder" => return Action::Apply,
        _ => {}
    }
    if f.verdict != "retry" {
        return Action::Card;
    }
    match f.class {
        // The retry loop makes this one; a second here would be two for one failure.
        FailClass::Outside if f.auto_retry_pending => Action::Card,
        FailClass::Outside => Action::Apply,
        FailClass::Code if f.no_code_change && !f.applied_recently => Action::Apply,
        FailClass::Code if !f.signature_retried => Action::Apply,
        FailClass::Code => Action::Card,
    }
}

/// Whether one of the task's diagnoses already applied a `retry` for a failure with `signature`.
pub fn retried_signature(rows: &[DiagnosisRow], signature: &str) -> bool {
    rows.iter().any(|r| {
        r.status == "applied"
            && matches!(r.verdict.as_str(), "retry" | "compound")
            && serde_json::from_str::<Value>(&r.args)
                .is_ok_and(|a| a["signature"].as_str() == Some(signature))
    })
}

/// The `retry` of a `compound` whose actions are only `file_task` (any number) and one `retry`
/// (task 2008): filing a proposed ticket is safe, so the option is decided as that retry. `None`
/// for anything else (explore, cancel, land_now, repair, two retries, no retry).
pub fn file_and_retry(args: &Value) -> Option<&Value> {
    let acts = args["actions"].as_array()?;
    let mut retry = None;
    for x in acts {
        match x["action"].as_str() {
            Some("file_task") => {}
            Some("retry") if retry.is_none() => retry = Some(x),
            _ => return None,
        }
    }
    retry
}

/// Whether one more session may run for a task that has had `so_far`.
pub fn may_run(so_far: usize) -> bool {
    so_far < MAX_PER_TASK
}

/// What a red-base cause diagnosis allows by itself (task 1713).
#[derive(Clone, Debug, PartialEq)]
pub enum RedBase {
    /// Not a red-base card, or its recommended option does something other than file a fix and
    /// wait for it.
    No,
    /// The whole recommended option is `file_task` and `wait_for`: apply it.
    Whole,
    /// The recommended option also holds `land_now`: apply the safe actions, and leave a card
    /// that offers `land_now` alone. Carries the safe actions and the card as it should stand.
    Split { safe: Vec<Value>, card: Value },
}

/// Read a submission's red-base plan. `land_now` is never applied by itself; any other action in
/// the recommended option keeps the whole card for the owner.
pub fn red_base_plan(a: &Value) -> RedBase {
    if a["cause"].as_str() != Some("base_red") {
        return RedBase::No;
    }
    let Some(opts) = a["options"].as_array() else {
        return RedBase::No;
    };
    let Some(at) = opts
        .iter()
        .position(|o| o["recommended"].as_bool() == Some(true))
    else {
        return RedBase::No;
    };
    let o = &opts[at];
    if recommended_who(a).owner_acts() {
        return RedBase::No;
    }
    let acts: Vec<Value> = match o["actions"].as_array().filter(|l| !l.is_empty()) {
        Some(l) => l.clone(),
        None => vec![pick_keys_with_action(o)],
    };
    let name = |x: &Value| x["action"].as_str().unwrap_or("").to_string();
    let safe: Vec<Value> = acts
        .iter()
        .filter(|x| matches!(name(x).as_str(), "file_task" | "wait_for"))
        .cloned()
        .collect();
    let land: Vec<Value> = acts
        .iter()
        .filter(|x| name(x) == "land_now")
        .cloned()
        .collect();
    if safe.is_empty() || safe.len() + land.len() != acts.len() {
        return RedBase::No;
    }
    if land.is_empty() {
        return RedBase::Whole;
    }
    let mut card = a.clone();
    card["options"][at]["actions"] = json!(land);
    card["options"][at]["recommended"] = json!(false);
    card["options"][at]["label"] = json!(format!(
        "Land now, with a debt: {}",
        o["label"].as_str().unwrap_or("")
    ));
    RedBase::Split { safe, card }
}

fn pick_keys_with_action(o: &Value) -> Value {
    let mut v = pick_keys(o);
    if let Some(a) = o["action"].as_str() {
        v["action"] = json!(a);
    }
    v
}

/// Whether the failure that began at `failed_at` may be diagnosed, given the task's rows: not
/// twice for one failure, and not past [`MAX_PER_TASK`]. A row with no failure time (an older
/// one) never matches a failure.
pub fn budget(rows: &[DiagnosisRow], failed_at: u64) -> Result<(), String> {
    if !may_run(rows.len()) {
        return Err(format!(
            "this task has had {} diagnoses, the most there are",
            MAX_PER_TASK
        ));
    }
    if failed_at != 0 && rows.iter().any(|r| r.failed_at == failed_at) {
        return Err("this failure has been diagnosed already".into());
    }
    Ok(())
}

/// [`budget`] for the owner's Fix: the per-task limit does not apply, but a failure that has a
/// session already (so this one, once it ends) is not diagnosed again. That is one request past
/// the budget for each failure entry.
pub fn budget_past(rows: &[DiagnosisRow], failed_at: u64) -> Result<(), String> {
    if failed_at != 0 && rows.iter().any(|r| r.failed_at == failed_at) {
        return Err("this failure has been diagnosed already".into());
    }
    Ok(())
}

/// Diagnoses that are running now: (daemon, task, started ms, model and effort). The daemon is
/// part of the key because task numbers repeat between daemons: one process can hold several
/// (the tests start many), and each numbers its tasks from 0.
static RUNNING: std::sync::Mutex<Vec<(String, u64, u64, String)>> =
    std::sync::Mutex::new(Vec::new());

/// The key of the daemon `d` in [`RUNNING`]: its data directory, which no two daemons share.
fn scope(d: &Daemon) -> String {
    d.cfg.data_dir.display().to_string()
}

/// A diagnosis running for `task` of daemon `d`: when it started and on what model and effort.
pub fn running(d: &Daemon, task: u64) -> Option<(u64, String)> {
    let scope = scope(d);
    RUNNING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|r| r.0 == scope && r.1 == task)
        .map(|r| (r.2, r.3.clone()))
        // A cause's session speaks for every task it lists.
        .or_else(|| crate::diagcause::live_for(d, task))
}

/// The running mark of `task`, for a session another module runs.
pub(crate) fn take_mark(d: &Daemon, task: u64) -> Option<RunMark> {
    RunMark::take(&scope(d), task)
}

/// Takes a task's running mark, and gives it back when dropped.
pub(crate) struct RunMark(String, u64);

impl RunMark {
    fn take(scope: &str, task: u64) -> Option<RunMark> {
        let mut v = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if v.iter().any(|r| r.0 == scope && r.1 == task) {
            return None;
        }
        v.push((scope.to_string(), task, now_ms(), String::new()));
        Some(RunMark(scope.to_string(), task))
    }
    pub(crate) fn ran_on(&self, text: &str) {
        let mut v = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = v.iter_mut().find(|r| r.0 == self.0 && r.1 == self.1) {
            r.3 = text.to_string();
        }
    }
}

impl Drop for RunMark {
    fn drop(&mut self) {
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|r| !(r.0 == self.0 && r.1 == self.1));
    }
}

/// The keys an option's action carries.
const ACTION_KEYS: [&str; 26] = [
    "action",
    "tasks",
    "step",
    "note",
    "reason",
    "kind",
    "duplicate_of",
    "evidence",
    "project",
    "title",
    "body",
    "priority",
    "after",
    "task",
    "where",
    "brief",
    "summary",
    "to_step",
    "path",
    "old",
    "new",
    "hash",
    "queue",
    "parts",
    "route_hint",
    "route_why",
];

fn pick_keys(o: &Value) -> Value {
    let mut act = serde_json::Map::new();
    for k in ACTION_KEYS {
        if !o[k].is_null() {
            act.insert(k.into(), o[k].clone());
        }
    }
    Value::Object(act)
}

/// What choosing an option does: its single action with the fields it needs, or for `actions`
/// of several `{"action": "compound", "actions": [...]}` (one is that action itself).
pub fn option_action(o: &Value) -> Value {
    if let Some(list) = o["actions"].as_array().filter(|l| !l.is_empty()) {
        if list.len() == 1 {
            return pick_keys(&list[0]);
        }
        return json!({"action": "compound", "actions": list.iter().map(pick_keys).collect::<Vec<_>>()});
    }
    pick_keys(o)
}

/// The recommended option of a submission, as the verdict (its action, `compound` for several)
/// and the arguments to carry it out (the option, with the submission's `summary` and
/// `no_code_change`). An older submission is its own verdict and arguments.
pub fn recommended(a: &Value) -> (String, Value) {
    let Some(opts) = a["options"].as_array() else {
        return (
            a["verdict"].as_str().unwrap_or("none").to_string(),
            a.clone(),
        );
    };
    let Some(o) = opts
        .iter()
        .find(|o| o["recommended"].as_bool() == Some(true))
    else {
        return ("none".into(), a.clone());
    };
    let act = option_action(o);
    let mut args = o.clone();
    if let Some(m) = act.as_object() {
        for (k, v) in m {
            args[k] = v.clone();
        }
    }
    for k in ["summary", "no_code_change"] {
        // A `repair` carries its own summary: what the change does.
        if k == "summary" && args[k].is_string() {
            continue;
        }
        args[k] = a[k].clone();
    }
    (act["action"].as_str().unwrap_or("none").to_string(), args)
}

/// What a card asks: for a cause that speaks for several tasks, all of them.
fn card_ask(task: u64, a: &Value) -> String {
    // A project problem has no task (task 3292).
    if a["kind"].as_str() == Some("problem") {
        return format!(
            "{}: what should happen next?",
            a["problem_line"].as_str().unwrap_or("A project problem")
        );
    }
    let tasks: Vec<u64> = a["tasks"]
        .as_array()
        .map(|l| l.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
    if let Some(sl) = a["slowdown"].as_object() {
        return format!(
            "`{}` `{}` got slower: what should happen next?",
            sl.get("series").and_then(Value::as_str).unwrap_or("?"),
            sl.get("key").and_then(Value::as_str).unwrap_or("?")
        );
    }
    match tasks.as_slice() {
        [] | [_] => format!("Task #{task} failed: what should happen next?"),
        many => format!(
            "Tasks {} are held by one cause: what should happen next?",
            many.iter()
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// The decision card of a submission with options: `Card::to_json`, each option carrying its
/// action arguments under `action`. `None` for an older single-verdict submission.
pub fn build_card(id: u64, task: u64, a: &Value) -> Option<Value> {
    build_card_with(id, task, a, &[])
}

/// [`build_card`], marking a `file_task` option that duplicates one of the `open` tasks.
pub fn build_card_with(
    id: u64,
    task: u64,
    a: &Value,
    open: &[(u64, String, String, String)],
) -> Option<Value> {
    use mason_adapter_api::card::{
        truncate, CardOption, Origin, EVIDENCE_LINES, EVIDENCE_LINE_MAX,
    };
    let opts = a["options"].as_array()?;
    let card = Card {
        ask: card_ask(task, a),
        why: truncate(a["summary"].as_str().unwrap_or("").trim(), WHY_MAX),
        options: opts
            .iter()
            .map(|o| {
                let owner_steps: Vec<mason_adapter_api::card::OwnerStep> = o["owner_steps"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(mason_adapter_api::card::OwnerStep::from_json)
                    .collect();
                let names: Vec<String> = match o["actions"].as_array() {
                    Some(l) => l
                        .iter()
                        .filter_map(|a| a["action"].as_str().map(String::from))
                        .collect(),
                    None => o["action"].as_str().map(String::from).into_iter().collect(),
                };
                CardOption {
                    label: format!(
                        "{}{}{}",
                        truncate(o["label"].as_str().unwrap_or("").trim(), OPTION_MAX),
                        dup_mark(o, open),
                        wait_mark(o)
                    ),
                    recommended: o["recommended"].as_bool() == Some(true),
                    who: mason_adapter_api::card::option_who(!owner_steps.is_empty(), &names),
                    owner_steps,
                    wait_for: vec![],
                }
            })
            .collect(),
        evidence: a["evidence_lines"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l.as_str())
            .take(EVIDENCE_LINES)
            .map(|l| truncate(l, EVIDENCE_LINE_MAX))
            .collect(),
        links: vec![],
        key: format!("diagnosis:{id}"),
        origin: Origin::Agent,
        problems: vec![],
        multi_select: false,
    };
    let mut v = card.to_json();
    for (i, o) in opts.iter().enumerate() {
        v["options"][i]["action"] = option_action(o);
    }
    Some(v)
}

/// What a `none` row says.
pub const NO_VERDICT: &str = "the session ended without a verdict";

/// The words of a pending diagnosis, as the alert and `mason task diagnosis` show them. A
/// submission with options reads as the card; an older one as its single verdict.
pub fn card_text(task: u64, id: u64, verdict: &str, a: &Value) -> String {
    card_text_with(task, id, verdict, a, &[])
}

/// A compound option's `wait_for` the label does not name: " (after #N lands)" (task 2725).
fn wait_mark(o: &Value) -> String {
    if o["actions"].as_array().is_none_or(|l| l.len() <= 1) {
        return String::new();
    }
    let label = o["label"].as_str().unwrap_or("");
    crate::diagcause::waits_of(o)
        .into_iter()
        .filter(|n| !label_names(label, *n))
        .map(|n| format!(" (after #{n} lands)"))
        .collect()
}

/// Whether `label` names task `n` (`#n` not followed by another digit).
fn label_names(label: &str, n: u64) -> bool {
    let key = format!("#{n}");
    label.match_indices(&key).any(|(i, _)| {
        !label[i + key.len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
    })
}

/// What a `file_task` option says when it duplicates an open task.
fn dup_mark(o: &Value, open: &[(u64, String, String, String)]) -> String {
    likely_duplicate(o, open).map_or(String::new(), |n| format!(" (likely a duplicate of #{n})"))
}

/// [`card_text`], marking a `file_task` option that duplicates one of the `open` tasks.
pub fn card_text_with(
    task: u64,
    id: u64,
    verdict: &str,
    a: &Value,
    open: &[(u64, String, String, String)],
) -> String {
    let s = |k: &str| a[k].as_str().unwrap_or("").trim().to_string();
    if let Some(opts) = a["options"].as_array() {
        let list: Vec<String> = opts
            .iter()
            .enumerate()
            .map(|(i, o)| {
                format!(
                    "{}. {}{}{}",
                    i + 1,
                    o["label"].as_str().unwrap_or("").trim(),
                    dup_mark(o, open),
                    if o["recommended"].as_bool() == Some(true) {
                        " (recommended)"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        return format!(
            "Task #{task} failed. Diagnosis #{id}: {}. Options: {}",
            s("summary"),
            list.join(" / ")
        );
    }
    // A session that ended without a verdict said nothing about the task (s1287).
    if verdict == "none" {
        return format!("Diagnosis #{id}: {NO_VERDICT}");
    }
    let what = match verdict {
        "retry" => format!(
            "run it again{} with this note: {}",
            if s("step").is_empty() {
                String::new()
            } else {
                format!(" from `{}`", s("step"))
            },
            s("note")
        ),
        "explore" => format!("send it back to exploring: {}", s("reason")),
        "close" => format!(
            "close it ({}{}): {}",
            s("kind"),
            a["duplicate_of"]
                .as_u64()
                .map_or(String::new(), |n| format!(" of #{n}")),
            s("evidence")
        ),
        _ => {
            let mut options = vec![format!("{} (recommended)", s("recommendation"))];
            options.extend(
                a["alternatives"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(String::from)),
            );
            format!("{}: {}", s("question"), options.join(" / "))
        }
    };
    format!(
        "Task #{task} failed on its own code. Diagnosis #{id}: {}. Suggested: {what}",
        s("summary")
    )
}

/// The words of a stored diagnosis: read from its card when it has one.
pub fn row_text(r: &DiagnosisRow) -> String {
    let a: Value = serde_json::from_str(&r.args).unwrap_or(json!({}));
    let card = serde_json::from_str::<Value>(&r.card)
        .ok()
        .and_then(|v| Card::from_json(&v));
    let who = match crate::diagcause::tasks_of(r).as_slice() {
        [one] => format!("Task #{one} failed"),
        many => format!(
            "Tasks {} are held by one cause",
            many.iter()
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    if r.verdict == "repeat" {
        return format!(
            "Task #{} repeated a red. Diagnosis #{} (a note for the next round, no card): {}. Note: {}",
            r.task,
            r.id,
            a["summary"].as_str().unwrap_or("").trim(),
            a["note"].as_str().unwrap_or("").trim()
        );
    }
    if r.verdict == "none" && card.is_none() {
        // A cause's row too: no task is said to have failed on anything.
        return format!("Diagnosis #{}: {NO_VERDICT}", r.id);
    }
    match card {
        Some(c) => format!(
            "{who}. Diagnosis #{}: {}. Options: {}",
            r.id,
            c.why,
            c.options
                .iter()
                .enumerate()
                .map(|(i, o)| format!(
                    "{}. {}{}",
                    i + 1,
                    o.label,
                    if o.recommended { " (recommended)" } else { "" }
                ))
                .collect::<Vec<_>>()
                .join(" / ")
        ),
        None => card_text(r.task, r.id, &r.verdict, &a),
    }
}

/// The tail of each of the newest log files under a task's directory.
pub(crate) fn log_tails(dir: &std::path::Path, files: usize, lines: usize) -> String {
    let mut logs: Vec<(std::time::SystemTime, std::path::PathBuf)> = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n != "host") {
                    stack.push(p);
                }
            } else if p.extension().is_some_and(|x| x == "log") {
                if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
                    logs.push((t, p));
                }
            }
        }
    }
    logs.sort_by_key(|l| std::cmp::Reverse(l.0));
    logs.iter()
        .take(files)
        .map(|(_, p)| {
            let text = std::fs::read_to_string(p).unwrap_or_default();
            format!(
                "--- {}\n{}",
                p.file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default(),
                crate::jobs::tail(&text, lines)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The batch a failure reason names (`landing failed: batch #12 ...`), if any.
pub(crate) fn batch_in_reason(reason: &str) -> Option<u64> {
    let at = reason.find("batch #")? + "batch #".len();
    let digits: String = reason[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// The red logs of a batch's folder (`t/batches/<N>/`): for each, the `.where` line (where it
/// ran) and the tail. A log is red when its `.exit` file says a non-zero code, or, with no such
/// file, when it shows an error or a failed test. They are copied into `task_dir/batch-<N>/` so the
/// evidence stays with the task (#2920). Empty when the batch left none.
pub(crate) fn batch_red_tails(
    batch_dir: &std::path::Path,
    task_dir: &std::path::Path,
    batch: u64,
    files: usize,
    lines: usize,
) -> String {
    let mut logs: Vec<(std::time::SystemTime, std::path::PathBuf)> = vec![];
    for e in std::fs::read_dir(batch_dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "log") {
            continue;
        }
        let text = std::fs::read_to_string(&p).unwrap_or_default();
        let red = match std::fs::read_to_string(p.with_extension("exit")) {
            Ok(code) => code.split_whitespace().next().is_some_and(|c| c != "0"),
            Err(_) => text.contains("FAILED") || text.contains("error"),
        };
        if red {
            if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
                logs.push((t, p));
            }
        }
    }
    logs.sort_by_key(|l| std::cmp::Reverse(l.0));
    let keep = task_dir.join(format!("batch-{batch}"));
    let mut out = vec![];
    for (_, p) in logs.iter().take(files) {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let text = std::fs::read_to_string(p).unwrap_or_default();
        let place = std::fs::read_to_string(p.with_extension("where")).unwrap_or_default();
        if std::fs::create_dir_all(&keep).is_ok() {
            let _ = std::fs::write(keep.join(&name), &text);
            if !place.is_empty() {
                let _ = std::fs::write(keep.join(&name).with_extension("where"), &place);
            }
        }
        out.push(format!(
            "--- batch #{batch}: {name} (ran on: {})\n{}",
            place.trim(),
            crate::jobs::tail(&text, lines)
        ));
    }
    out.join("\n")
}

/// The evidence of a failure: the newest task log, and for a failure naming `batch #N` the red
/// logs of that batch first (#2920).
pub(crate) fn failure_evidence(
    cfg: &crate::config::DaemonConfig,
    task: u64,
    reason: &str,
    files: usize,
    lines: usize,
) -> String {
    let dir = cfg.task_dir(task);
    let own = log_tails(&dir, files, lines);
    let Some(n) = batch_in_reason(reason) else {
        return own;
    };
    let batches = cfg
        .task_dir(0)
        .parent()
        .map_or_else(
            || std::path::PathBuf::from("."),
            std::path::Path::to_path_buf,
        )
        .join("batches")
        .join(n.to_string());
    let theirs = batch_red_tails(&batches, &dir, n, 6, lines);
    match (theirs.is_empty(), own.is_empty()) {
        (true, _) => own,
        (false, true) => theirs,
        (false, false) => format!("{theirs}\n{own}"),
    }
}

/// What every diagnosis prompt says about the `cause` (task 1395).
pub const CAUSE_ASK: &str = "Always give `cause`, what went wrong, as one of: `plan_gap` (the \
plan missed or got something wrong), `misread_task` (the task was misunderstood), \
`missing_test` (a test is missing or too weak), `code_defect` (the code is wrong), `flaky_test`, \
`base_red` (the base branch is already red), `environment` (the machine, the network or an \
outside service), `pipeline_defect` (MASON itself) or `other` (say what in `cause_note`). The \
first four are the task's own work; for any other the recommended option must hold a fix-later \
action (`file_task`, or `wait_for` on an open task) and a fix-now action (`land_now`, `retry`, \
`wait_for` or `open_session`). Say who acts: an option the owner acts on (it has \
`owner_steps` or an `open_session` action) starts its label with \"You \", lists in \
`owner_steps` what the owner does (work by hand counts as owner work, not only commands: leave \
`run` empty and say in `why` and `expect` what to do and how to tell it is done) and also holds a \
`retry`, `explore`, `close`, `cancel` or `wait_for` that MASON applies when the owner presses \
Done; a label MASON carries out alone never starts with \"You\".";

/// The prompt: what the agent is shown. Pure over its inputs.
#[allow(clippy::too_many_arguments)]
pub fn prompt(
    number: u64,
    title: &str,
    body: &str,
    plan: Option<&Value>,
    reason: &str,
    history: &str,
    tried: Option<&str>,
    logs: &str,
    diffstat: &str,
    steps: &[String],
    related: &[(u64, String)],
) -> String {
    format!(
        "Task #{number} failed and no one is watching. You are the diagnosis: \
         look at the worktree you are in (you may not change any file) and put the owner's choice \
         to them as a decision card. End with exactly one call of `submit_diagnosis`: a `summary` \
         of what went wrong and why, and 2 to 4 `options` the owner can choose between, exactly \
         one `recommended`. Each option must be complete enough to carry out without further \
         questions, and has one `action`: `retry` (run again from one of the steps {steps}; give a \
         `note` for the next agent: what went wrong and what to do differently), `explore` (the \
         plan does not hold: give the `reason`), `close` (the work is already done, or a \
         duplicate of another task: give the `evidence`, and `duplicate_of` for a duplicate) or \
         `cancel`. The note in a `retry` or `explore` option is what the next agent is told, so \
         splitting the task, landing a partial change or re-scoping are written as notes on those \
         actions. When the cause is in the task's own branch or worktree state and a small change \
         puts it right (a merge left half-done, a missed rebase, a one-line compile or fmt error, a \
         test the change broke in an obvious way), recommend a `repair` with a `summary` of the \
         change and, if it should not be the step after develop, a `to_step`: another session \
         makes the change under the develop step's guards and MASON runs the task again from \
         there, tested and reviewed. A repair is made once per failure; if you cannot fix the task \
         and have no option you would recommend, give `handoff` with a `brief` instead of \
         `options`. Say in the summary why the recommended option beats the others. Set \
         `no_code_change` only if the code is right and running it again is expected to pass; \
         MASON then retries by itself. If settling the cause needs a suite run on another machine \
         and you have `run_check`, call it with `suite` and `tests` (a diagnostic run of that one \
         suite with filters, answered with its output) before you put a question to the owner; \
         ask the owner only for what no suite can do (hardware, accounts, physical access). {causes} Put the decisive lines that back the cause in `evidence_lines`, and copy the lines your diagnosis rests on, exactly, into `quote` \
         (1 to 10 lines from the failure, the test logs or the code you blame; a quote that is not found is refused).\n\n\
         # The task\n{title}\n\n{body}\n\n\
         # The plan\n{plan}\n\n\
         # Why it failed\n{reason}\n\n\
         # What each round was told\n{history}\n\n{tried}\
         # The end of the last test logs\n{logs}\n\n\
         # git diff --stat against the base\n{diffstat}\n\n\
         # Open or recently landed tasks that may cover this (wait on one instead of filing a duplicate)\n{related}\n\n\
         If one of them covers the cause, the fix-later action is `wait_for` on it (or a `retry` \
         whose note names it), not `file_task`. The state of each is in brackets: `wait_for` only a task \
         that is queued or started; for a proposed one recommend queuing it (a `wait_for` on a \
         proposed task is marked so that the owner's answer queues it first); for a landed one, \
         just `retry`; a canceled or failed one is never waited for. A task you file says how much \
         testing it needs in its body's front matter (`testing: none|smoke|medium|full`, from what \
         it changes; `medium` when you cannot tell).\n",
        related = if related.is_empty() {
            "(none)".to_string()
        } else {
            related
                .iter()
                .map(|(n, t)| format!("- #{n}: {t}"))
                .collect::<Vec<_>>()
                .join("\n")
        },
        steps = steps.join(", "),
        causes = CAUSE_ASK,
        plan = plan.map_or("(none)".to_string(), |p| p.to_string()),
        tried = tried.map_or(String::new(), |t| format!("{t}\n\n")),
        history = if history.trim().is_empty() {
            "(nothing was recorded)"
        } else {
            history
        },
        logs = if logs.trim().is_empty() {
            "(no logs)"
        } else {
            logs
        },
        diffstat = if diffstat.trim().is_empty() {
            "(no change on the branch)"
        } else {
            diffstat
        },
    )
}

/// A task has just entered Failed: start a diagnosis unless the automatic retry loop has a retry
/// coming, the project has them off, or the budget is spent.
pub fn on_failed(d: &Arc<Daemon>, task: TaskId, run: StepRunId) {
    if let Err(why) = start(d, task, run, false) {
        tracing::debug!(task = task.0, "no diagnosis: {why}");
    }
}

/// Start a diagnosis of a failed task. `manual`: the owner asked, so a pending automatic retry and
/// the project's switch do not stop it; the budget and a running session still do.
pub fn start(d: &Arc<Daemon>, task: TaskId, run: StepRunId, manual: bool) -> Result<(), String> {
    start_with(
        d,
        task,
        run,
        Opts {
            manual,
            ..Default::default()
        },
    )
}

/// How a session was asked for (task 1111).
#[derive(Clone, Debug, Default)]
pub struct Opts {
    /// The owner asked: a pending automatic retry and the project's switch do not stop it.
    pub manual: bool,
    /// The failure is the owner's own call: the session ends in a card, whatever it recommends.
    pub card_only: bool,
    /// The task is not failed but stuck: the key of the health finding that says so. Such a
    /// session may only fix by `unblock` or `release_holder`, or hand off.
    pub stall: Option<String>,
    /// The owner pressed Fix: one session past the budget of [`MAX_PER_TASK`] for each failure.
    pub past_budget: bool,
}

/// Was a launch refused only because the task closed and its directory went with it? A cancel
/// while the diagnosis starts removes the worktree it was to run in; the refusal says nothing
/// about the agent CLI, and holding the project for it would stop every claim for
/// [`crate::agentbin::TRANSIENT_HOLD`].
fn closed_under_it(d: &Daemon, task: TaskId, wt: &std::path::Path) -> bool {
    !wt.exists()
        && d.world().is_ok_and(|w| {
            w.tasks
                .get(&task)
                .is_some_and(|t| matches!(t.state, State::Canceled | State::Landed))
        })
}

/// [`start`] with its options.
pub fn start_with(d: &Arc<Daemon>, task: TaskId, run: StepRunId, opts: Opts) -> Result<(), String> {
    let manual = opts.manual;
    let failed_at = {
        let w = d.world().map_err(|e| e.to_string())?;
        let t = w.tasks.get(&task).ok_or("no such task")?;
        if t.state != State::Failed && opts.stall.is_none() {
            return Err(format!("#{} is not failed", task.0));
        }
        if t.state == State::Failed && opts.stall.is_some() {
            return Err(format!("#{} has failed since", task.0));
        }
        if !manual && t.state == State::Failed {
            if crate::autoretry::pending(d, t) {
                return Err("an automatic retry is coming".into());
            }
            if !d.project(t.project).is_some_and(|p| p.diagnose) {
                return Err("the project has diagnoses off".into());
            }
        }
        t.state_entered_at.0
    };
    // No session can start while the project's agent cannot (s1287), whoever asks.
    let project = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&task).map(|t| t.project));
    if let Some(pid) = project.filter(|p| crate::agentbin::check(d, *p)) {
        let why = crate::agentbin::why(d, pid).unwrap_or_default();
        return Err(format!("the project's agent CLI cannot be started: {why}"));
    }
    // Counted before the session, and the mark taken before the thread: two callers do not start
    // two sessions.
    let rows = d.store.diagnoses(Some(task.0)).map_err(|e| e.to_string())?;
    if opts.past_budget {
        budget_past(&rows, failed_at)?;
    } else {
        budget(&rows, failed_at)?;
    }
    // The streak of sessions without a verdict is a pipeline fault: nothing new starts until it
    // has stood down, and the tasks wait (a "no session started" row) instead of being handed
    // off one by one (#2922).
    if !manual && crate::fallback::paused(&d.store.diagnoses(None).unwrap_or_default(), now_ms()) {
        return Err(
            "recovery is paused: the last sessions all ended without a verdict (see the alert)"
                .into(),
        );
    }
    let mark = RunMark::take(&scope(d), task.0).ok_or("a diagnosis is already running")?;
    let d = d.clone();
    std::thread::Builder::new()
        .name(format!("diagnose-{}", task.0))
        .spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                diagnose(&d, task, run, failed_at, &mark, &opts)
            }));
            if r.is_err() {
                tracing::error!(task = task.0, "the diagnosis panicked");
                crate::recovery::handoff_without_verdict(
                    &d,
                    task,
                    "the recovery session failed inside the daemon",
                );
            }
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn diagnose(
    d: &Arc<Daemon>,
    task: TaskId,
    run: StepRunId,
    failed_at: u64,
    mark: &RunMark,
    opts: &Opts,
) {
    let Ok(w) = d.world() else {
        if opts.stall.is_none() {
            crate::fallback::no_session(d, task, failed_at, "the world could not be read");
        }
        return;
    };
    let Some(t) = w.tasks.get(&task) else { return };
    if t.state != State::Failed && opts.stall.is_none() {
        return;
    }
    let stalled_in = (t.state != State::Failed).then(|| {
        format!(
            "{} for {} min",
            mason_store::state_name(t.state),
            now_ms().saturating_sub(t.state_entered_at.0) / 60_000
        )
    });
    if d.project(t.project).is_none() {
        if opts.stall.is_none() {
            crate::fallback::no_session(d, task, failed_at, "the task's project is not registered");
        }
        return;
    }
    let so_far = d
        .store
        .diagnoses(Some(task.0))
        .map_or(MAX_PER_TASK, |v| v.len());
    let reason = t.failure.clone().unwrap_or_default();
    let (title, body) = (t.title.clone(), t.body.clone());
    let steps: Vec<String> = crate::jobs::task_step_names(d, task);
    let c = match crate::jobs::ctx(d, task, run) {
        Ok(c) => c,
        Err(e) => {
            if opts.stall.is_none() {
                crate::fallback::no_session(
                    d,
                    task,
                    failed_at,
                    &format!("the step context could not be made: {e}"),
                );
            }
            return;
        }
    };
    // A diagnosis asked for late reads a worktree the sweep may have removed (s1145).
    if let Err(e) = crate::worktrees::restore(d, task) {
        tracing::warn!(task = task.0, "the worktree could not be added again: {e}");
    }
    // A task that failed before its worktree was made has no branch either, and no CLI starts
    // in a directory that is not there: the session reads a checkout of the base.
    let checkout = BaseCheckout {
        project: &c.project,
        dir: (!c.wt.exists()).then(|| crate::diagcause::make_checkout(d, task.0, &c.project)),
    };
    let wt = checkout.dir.as_deref().unwrap_or(&c.wt);
    let dir = c.task_dir();
    let plan: Option<Value> = std::fs::read_to_string(dir.join("plan.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let history = std::fs::read_to_string(dir.join("feedback-history.txt")).unwrap_or_default();
    let base = c.project.base_ref();
    let diffstat = mason_landing::git::run(wt, &["diff", "--stat", &format!("{base}...HEAD")])
        .unwrap_or_default();
    let text = prompt(
        task.0,
        &title,
        &body,
        plan.as_ref(),
        &reason,
        &history,
        {
            let change: Option<Value> = std::fs::read_to_string(dir.join("change.json"))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok());
            [
                crate::criteria::block(plan.as_ref(), change.as_ref()),
                crate::prompts::tried_block(&crate::tried::rounds(&dir)),
                crate::prompts::edits_block(&dir),
            ]
            .into_iter()
            .flatten()
            .reduce(|a, b| format!("{a}\n\n{b}"))
        }
        .as_deref(),
        &failure_evidence(&d.cfg, task.0, &reason, 3, 40),
        &diffstat,
        &steps,
        &related_tasks(
            d,
            task,
            &reason,
            &failure_evidence(&d.cfg, task.0, &reason, 3, 40),
        ),
    );
    let text = match (&opts.stall, &stalled_in) {
        (Some(key), Some(how)) => format!(
            "NOTE: this task has not failed. It is stuck: it has been {how} with no progress \
             (health finding `{key}`). Look at why. You may fix it only with an option whose \
             action is `unblock` (release the task's blockers) or `release_holder` (stop its \
             stuck command host), recommended and applied by MASON by itself, or give `handoff` \
             with a `brief`. Whichever you give, `submit_diagnosis` also needs `cause` and \
             `evidence_lines`, or it is refused.\n\n{text}"
        ),
        _ => text,
    };
    // The account (task 4593): the task's recorded one while it accepts.
    let first = crate::sidepick::pick(d, &c.project, true);
    let spec_on = |p: &crate::config::ProjectCfg, repeat: bool| {
        let (agent, eff) = crate::jobs::session_agent_for(d, p);
        let (mut spec, ran_on) = if repeat {
            repeat_session_spec(&text, wt, p, &eff, agent.provider)
        } else {
            session_spec(&text, wt, p, &eff, agent.provider)
        };
        spec.model = crate::sidepick::account_model(d, &p.account).or(spec.model);
        (spec, ran_on)
    };
    let mut ran_on = spec_on(&first, false).1;
    mark.ran_on(&ran_on);
    // The agent's messages and calls, kept as they happen for the DIAGNOSIS view (task 3291).
    let rec = crate::diagview::Recorder::begin(d, task.0, "task", "", &ran_on);
    // The quote must be in what the agent was given or can read: the failure, the task and
    // plan, what the rounds were told, the whole test logs, or the diff of the branch.
    let materials = {
        let diff =
            mason_landing::git::run(wt, &["diff", &format!("{base}...HEAD")]).unwrap_or_default();
        vec![
            ("the failure reason".to_string(), reason.clone()),
            (
                "the task text and plan".to_string(),
                format!(
                    "{title}\n{body}\n{}",
                    plan.as_ref()
                        .map_or(String::new(), |p| p.to_string().replace("\\n", "\n"))
                ),
            ),
            ("what each round was told".to_string(), history.clone()),
            (
                "the test logs".to_string(),
                failure_evidence(&d.cfg, task.0, &reason, 20, 200_000),
            ),
            (format!("the diff against {base}"), diff),
        ]
    };
    // One session: its contract, the quote check, the slot, the run. Called again for the tier
    // retry of a crash, a lost host or the deadline (#2922).
    let attempt = |p: &crate::config::ProjectCfg,
                   spec: SessionSpec,
                   tag: &str|
     -> Result<mason_adapters::runner::StepReport, Early> {
        let materials = materials.clone();
        let validator: mason_adapter_api::contract::Validator = Box::new(move |tool, args| {
            if tool != "submit_diagnosis" {
                return Ok(());
            }
            match args["quote"].as_str() {
                Some(q) => mason_adapter_api::contract::check_quote(q, &materials)
                    .map_err(|why| vec![format!("quote: {why}")]),
                None => Ok(()),
            }
        });
        let v = Some(validator);
        let contract = ContractHandle::with_validator(StepKind::Diagnose, Box::new(NoChecks), v);
        contract.set_card_tasks(vec![task.0]);
        crate::statetools::attach(&contract, d);
        let key = format!("t{}r{}diag{}{tag}", task.0, run.0, so_far);
        let sock = d.cfg.sockets_dir().join(format!("{key}.sock"));
        if let Err(e) = contract.serve_session(d, &sock) {
            // Not silent (task 1675): a session that cannot start leaves the owner a brief and an
            // alert, not a failed task nobody looks at and a card that never comes.
            tracing::warn!(task = task.0, sock = %sock.display(), "the diagnosis contract could not be served: {e}");
            return Err(Early::Socket(format!(
                "the recovery session could not start: its contract socket {} could not be served ({e})",
                sock.display()
            )));
        }
        let mut spec = spec;
        spec.env = c.project.agent_env.clone();
        spec.env.retain(|(k, _)| k != "MASON_TASK");
        spec.env.push(("MASON_TASK".into(), task.0.to_string()));
        spec.tool_timeout = std::time::Duration::from_secs(120);
        spec.deadline = Some(std::time::Duration::from_secs(900));
        spec.run_key = Some(key);
        spec.on_agent_event = Some(rec.hook());
        // The same session slot an agent step takes; the diagnosis waits for it like any request
        // (until the task closes or the wait is too long) and gives it back when it ends.
        let Ok(slot) = crate::jobs::acquire_llm_on(&c, &p.account) else {
            contract.shutdown();
            return Err(Early::Slot);
        };
        let adapter = crate::jobs::adapter_in(&c, p);
        let runner = StepRunner::new(adapter.as_ref(), RunnerConfig::default());
        let report = runner.run(spec, &contract);
        drop(slot);
        contract.shutdown();
        Ok(report)
    };
    // No session ran: the failure waits, and recovery tries it again later.
    let waiting = |why: &str| {
        if opts.stall.is_none() {
            crate::fallback::no_session(d, task, failed_at, why);
        }
    };
    let early = |e: Early| match e {
        Early::Socket(why) => crate::recovery::handoff_without_verdict(d, task, &why),
        Early::Slot => {
            waiting("no LLM session slot was given (the task closed or the wait was too long)")
        }
        Early::Network(why) => waiting(&why),
        Early::Moot => {}
    };
    // A session that could not reach its API looked at nothing either (#3937): the network is
    // waited out with no slot held and the same session runs again. It is not a crash, so it
    // takes no rung of the ladder and leaves no diagnosis row.
    let still_wanted = || {
        d.world().is_ok_and(|w| {
            w.tasks.get(&task).is_some_and(|t| {
                if opts.stall.is_some() {
                    !matches!(t.state, State::Landed | State::Canceled)
                } else {
                    t.state == State::Failed && t.state_entered_at.0 == failed_at
                }
            })
        })
    };
    let mut net_waits = 0usize;
    let mut net_waited = std::time::Duration::ZERO;
    let mut reaching = |p: &crate::config::ProjectCfg, spec: SessionSpec, tag: &str| loop {
        let again = match net_waits {
            0 => tag.to_string(),
            n => format!("{tag}net{n}"),
        };
        let report = attempt(p, spec.clone(), &again)?;
        let detail = match &report.end {
            StepEnd::Failed(mason_adapters::runner::FailReason::Crash { detail })
                if crate::net::agent_unreachable(detail) =>
            {
                detail
            }
            _ => return Ok(report),
        };
        d.net.note(now_ms(), task.0);
        if net_waited >= d.cfg.network_agent_hold {
            return Err(Early::Network(format!(
                "the agent could not reach its API after waiting {} s: {detail}",
                net_waited.as_secs()
            )));
        }
        let wait = d
            .cfg
            .network_backoff
            .get(net_waits)
            .or(d.cfg.network_backoff.last())
            .copied()
            .unwrap_or(std::time::Duration::from_secs(10));
        tracing::warn!(
            task = task.0,
            "the diagnosis could not reach its API, trying again in {} s: {detail}",
            wait.as_secs()
        );
        if d.wait_for_shutdown(wait) || !still_wanted() {
            return Err(Early::Moot);
        }
        net_waited += wait;
        net_waits += 1;
    };
    let mut on = first.clone();
    let reached = crate::sidepick::run_from(d, &c.project, first, true, task.0, |p, moved| {
        on = p.clone();
        let (spec, said) = spec_on(p, false);
        if !moved.is_empty() {
            mark.ran_on(&said);
            rec.ran_on(&said);
        }
        ran_on = said;
        let report = reaching(p, spec, moved);
        let refused = report.as_ref().ok().and_then(|r| r.hold().cloned());
        (report, refused)
    });
    let mut report = match reached {
        Ok(r) => r,
        Err(e) => return early(e),
    };
    // A session that never started looked at nothing: it spends no budget and says nothing
    // about the task (s1287).
    if let Some(said) = crate::agentbin::could_not_start(&report.end) {
        if !closed_under_it(d, task, wt) {
            crate::agentbin::launch_failed(d, c.project_id, said);
        }
        return;
    }
    // Rung one of the ladder: a crash, a lost host or the deadline is tried once more at another
    // tier. The row is a recovery row, not a diagnosis, so no budget is spent (#2922).
    if !matches!(report.end, StepEnd::Accepted { .. }) {
        let end = end_name(&report.end);
        let rows = d.store.recoveries(Some(task.0)).unwrap_or_default();
        if crate::fallback::next_rung(&end, &rows, failed_at) == crate::fallback::Rung::Tier {
            crate::fallback::note_tier_attempt(d, task.0, failed_at, &end);
            let (spec2, ran2) = spec_on(&on, true);
            mark.ran_on(&ran2);
            rec.ran_on(&ran2);
            match reaching(&on, spec2, "alt") {
                Ok(r) => {
                    if let Some(reason) = r.hold() {
                        crate::holds::observe_end(d, &on.account, task.0, reason);
                    }
                    if let Some(said) = crate::agentbin::could_not_start(&r.end) {
                        if !closed_under_it(d, task, wt) {
                            crate::agentbin::launch_failed(d, c.project_id, said);
                        }
                        return;
                    }
                    report = r;
                    ran_on = ran2;
                }
                Err(e) => return early(e),
            }
        }
    }
    let StepEnd::Accepted { submission, .. } = report.end else {
        let end = end_name(&report.end);
        tracing::info!(task = task.0, end = %end, "the diagnosis ended without a verdict");
        // Counted all the same, so a session that never answers is not tried again and again.
        // The row is never a card or words about the task (`card_text`). It keeps how the
        // session ended and what it called, so the cause can be read from the row (s1535).
        let _ = d.store.add_diagnosis(
            task.0,
            "none",
            &json!({
                "ran_on": ran_on,
                "end": end,
                "rejections": report.rejections,
                "tool_calls": report.tool_calls,
            })
            .to_string(),
            "none",
            now_ms(),
            failed_at,
        );
        // Nothing is left behind but the failure line, so the daemon writes the brief itself.
        // The ladder goes on: the streak pauses recovery, else a retry from develop, else the
        // owner (#2922).
        crate::fallback::after_no_verdict(
            d,
            task,
            &end,
            "the recovery session ended without a verdict",
        );
        return;
    };
    let mut submission = submission;
    if let Some(o) = submission.as_object_mut() {
        o.insert("ran_on".into(), json!(ran_on));
    }
    record_verdict(d, c.task, submission);
}

/// Why a session attempt ended before it had a report.
enum Early {
    /// The contract socket could not be served: the owner gets a brief.
    Socket(String),
    /// The slot wait ended without a slot.
    Slot,
    /// The API stayed out of reach for all of `network_agent_hold`.
    Network(String),
    /// The task moved on, or the daemon stops, while the network was waited for.
    Moot,
}

/// How a session that gave no verdict ended, in words a row can keep: `deadline`, `no_submission`
/// (it stopped without calling the tool), `crash: ..`, `host_lost: ..`, `hold`, `asked`, ...
pub fn end_name(end: &StepEnd) -> String {
    use mason_adapters::runner::FailReason;
    match end {
        StepEnd::Accepted { .. } => "accepted".into(),
        StepEnd::ExplorationRequested { .. } => "exploration_requested".into(),
        StepEnd::Asked { .. } => "asked".into(),
        StepEnd::Suspended { .. } => "suspended".into(),
        StepEnd::Hold(_) => "hold".into(),
        StepEnd::Failed(FailReason::NoResult { .. }) => "no_submission".into(),
        StepEnd::Failed(FailReason::Timeout) => "deadline".into(),
        StepEnd::Failed(FailReason::Crash { detail }) => format!("crash: {detail}"),
        StepEnd::Failed(FailReason::HostRefusal { detail }) => format!("host_refusal: {detail}"),
        StepEnd::Failed(FailReason::HostLost { detail }) => format!("host_lost: {detail}"),
    }
}

/// Sessions in a row that ended without a verdict before the daemon says so.
pub const NO_VERDICT_STREAK: usize = 3;

/// One alert when the last [`NO_VERDICT_STREAK`] diagnoses all ended without a verdict: the
/// recovery path is probably broken, not the tasks.
pub fn no_verdict_alert(rows: &[DiagnosisRow]) -> Option<(String, String, String)> {
    let last: Vec<&DiagnosisRow> = rows.iter().rev().take(NO_VERDICT_STREAK).collect();
    if last.len() < NO_VERDICT_STREAK || !last.iter().all(|r| r.verdict == "none") {
        return None;
    }
    let ends: Vec<String> = last
        .iter()
        .map(|r| {
            serde_json::from_str::<Value>(&r.args)
                .ok()
                .and_then(|a| a["end"].as_str().map(String::from))
                .unwrap_or_else(|| "not recorded".into())
        })
        .collect();
    Some((
        format!("diagnosis-no-verdict:{}", last[0].id),
        "needs_you".to_string(),
        format!(
            "The last {NO_VERDICT_STREAK} recovery sessions ended without a verdict (ends: {}); \
             see `mason task diagnosis <id>`",
            ends.join(", ")
        ),
    ))
}

/// The checkout of the base [`diagnose`] made for a session, removed when the session is over.
pub(crate) struct BaseCheckout<'a> {
    pub(crate) project: &'a crate::config::ProjectCfg,
    pub(crate) dir: Option<std::path::PathBuf>,
}

impl Drop for BaseCheckout<'_> {
    fn drop(&mut self) {
        crate::diagcause::remove_checkout(self.project, self.dir.as_deref());
    }
}

/// The project's model and effort keys name the preferred provider's models and efforts: on
/// another provider's account they are dropped and that provider's own pair stands (task 2961).
fn preferred_only(
    project: &crate::config::ProjectCfg,
    on: crate::config::Provider,
    model: &Option<String>,
    effort: &Option<String>,
) -> (Option<String>, Option<String>) {
    if project.agent().provider == on {
        (model.clone(), effort.clone())
    } else {
        (None, None)
    }
}

/// The session the diagnosis runs, with the model and effort the project, the provider file
/// and the built-in table settle on, and the words that say what they were.
pub fn session_spec(
    text: &str,
    wt: &std::path::Path,
    project: &crate::config::ProjectCfg,
    eff: &crate::tiermap::Effective,
    provider: crate::config::Provider,
) -> (SessionSpec, String) {
    let (entry, from) = crate::tiermap::diagnose_entry(
        eff,
        provider,
        preferred_only(
            project,
            provider,
            &project.diagnose_model,
            &project.diagnose_effort,
        ),
    );
    spec_of(text, wt, entry, from)
}

/// [`session_spec`] for a repeated-red diagnosis (task 1269): the deep tier's model and effort
/// unless `diagnose_repeat_model` / `diagnose_repeat_effort` name them.
pub fn repeat_session_spec(
    text: &str,
    wt: &std::path::Path,
    project: &crate::config::ProjectCfg,
    eff: &crate::tiermap::Effective,
    provider: crate::config::Provider,
) -> (SessionSpec, String) {
    let (entry, from) = crate::tiermap::repeat_entry(
        eff,
        preferred_only(
            project,
            provider,
            &project.diagnose_repeat_model,
            &project.diagnose_repeat_effort,
        ),
    );
    spec_of(text, wt, entry, from)
}

fn spec_of(
    text: &str,
    wt: &std::path::Path,
    entry: mason_definition::tiers::Entry,
    from: mason_definition::tiers::MapSource,
) -> (SessionSpec, String) {
    let mut spec = SessionSpec::new(StepKind::Diagnose, text, wt);
    spec.model = entry.model.clone();
    spec.effort = entry.effort.clone();
    (spec, mason_definition::tiers::diagnose_text(&entry, from))
}

/// The options with the recommended one first and the others in their order, so the card shows
/// it first and an option's number means the same on the card and in the stored actions.
pub fn recommended_first(mut a: Value) -> Value {
    if let Some(opts) = a["options"].as_array_mut() {
        // Stable: `false` sorts before `true`, so key on "not recommended".
        opts.sort_by_key(|o| o["recommended"].as_bool() != Some(true));
    }
    a
}

/// Store a submitted diagnosis, and apply its recommended option or leave the card pending.
pub fn record_verdict(d: &Arc<Daemon>, task: TaskId, a: Value) {
    let a = recommended_first(a);
    // A hand-off stands in for the card: the brief is kept and the owner is told.
    if a["handoff"].is_object() {
        crate::recovery::record_handoff(d, task, &a);
        return;
    }
    let now = now_ms();
    let Ok(w) = d.world() else { return };
    // A `wait_for` on a task that cannot be waited for is made right before the card is built
    // and before the recommendation is decided (task 2725).
    let a = crate::diagcause::fix_options(task.0, &a, &w, &|t| crate::diagcause::can_queue(d, t)).0;
    let (verdict, rec_args) = recommended(&a);
    let Some(t) = w.tasks.get(&task) else { return };
    let failed_at = t.state_entered_at.0;
    // A task that is stuck, not failed, has no card to answer: only the fixes aimed at it apply,
    // and anything else is handed off with what the session found.
    if t.state != State::Failed && !matches!(verdict.as_str(), "unblock" | "release_holder") {
        drop(w);
        crate::recovery::handoff_from_card(d, task, &a);
        return;
    }
    let signature = crate::health::signature(t.failure.as_deref().unwrap_or(""));
    // A compound of `file_task` and one `retry` is decided as that retry (task 2008); the whole
    // option is still what is carried out.
    let (decide_verdict, no_code_change) = match (verdict.as_str(), file_and_retry(&rec_args)) {
        ("compound", Some(r)) => (
            "retry",
            r["no_code_change"]
                .as_bool()
                .or_else(|| rec_args["no_code_change"].as_bool())
                .unwrap_or(false),
        ),
        _ => (
            verdict.as_str(),
            rec_args["no_code_change"].as_bool().unwrap_or(false),
        ),
    };
    let recent = d
        .store
        .diagnoses(Some(task.0))
        .unwrap_or_default()
        .iter()
        .any(|r| r.status == "applied" && now.saturating_sub(r.decided_ms) < AUTO_WINDOW_MS);
    let action = decide(Facts {
        is_self: d.project(t.project).is_some_and(|p| p.self_cfg.is_some()),
        class: t.failure_class.unwrap_or(FailClass::Code),
        verdict: decide_verdict,
        no_code_change,
        applied_recently: recent,
        auto_retry_pending: crate::autoretry::pending(d, t),
        // An option the owner acts on is never applied by itself (task 2511).
        card_only: crate::recovery::card_only(d, task.0, failed_at)
            || recommended_who(&a).owner_acts()
            // Queuing a proposed task is the owner's to choose.
            || rec_args.to_string().contains("\"queue\":true"),
        repaired_before: crate::recovery::repaired_before(d, task.0, &signature),
        red_base_safe: false,
        signature_retried: retried_signature(
            &d.store.diagnoses(Some(task.0)).unwrap_or_default(),
            &signature,
        ),
    });
    drop(w);
    let mut a = a;
    a["signature"] = json!(signature);
    let task = task.0;
    let status = if action == Action::Apply {
        "applied"
    } else {
        "pending"
    };
    let card_args = a.clone();
    let open = open_tasks(d);
    // A card is handed to triage before the pipeline may take it (decision 4803).
    let gate = decide_gate();
    let Ok(id) = d.store.add_diagnosis_with_card(
        task,
        &verdict,
        &a.to_string(),
        status,
        (now, failed_at),
        move |id| build_card_with(id, task, &card_args, &open).map(|c| c.to_string()),
    ) else {
        return;
    };
    // A card left for the owner is read by triage first, whatever the cause (tasks 1271, 2096;
    // only where the project has not turned it off).
    if action != Action::Apply {
        crate::triage::on_failure_card(d, TaskId(task));
    }
    drop(gate);
    if action == Action::Apply {
        let _ = d.store.set_diagnosis_status(id, "applied", now);
        match apply_args(d, task, &verdict, &rec_args, true) {
            Ok(what) => tracing::info!(task, "diagnosis #{id} applied by itself: {what}"),
            Err(e) => {
                tracing::warn!(task, "the diagnosis could not be applied: {e}");
                let _ = d.store.set_diagnosis_status(id, "pending", 0);
                // A card left for the owner is read by triage like the other paths (#2922).
                crate::triage::on_failure_card(d, TaskId(task));
            }
        }
    }
    d.poke();
}

/// The task number a `duplicate of #N` refusal names.
pub(crate) fn duplicate_in(why: &str) -> Option<u64> {
    let i = why.find(crate::proposals::DUPLICATE_OF)?;
    why[i + crate::proposals::DUPLICATE_OF.len()..]
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// Names of jobs, suites and tests in the failure: tokens with `-`, `_` or `::` in them.
fn needles(texts: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for t in texts {
        for w in
            t.split(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.' | '/')))
        {
            let w = w.trim_matches(|c: char| !c.is_alphanumeric());
            if w.chars().count() >= 5
                && w.chars().count() <= 60
                && w.contains(['-', '_', ':'])
                && !w.contains('/')
                && !out.iter().any(|o| o == w)
            {
                out.push(w.to_string());
            }
        }
    }
    out.truncate(40);
    out
}

/// Open tasks, and ones landed in the last 14 days, of the task's project and the pipeline's,
/// that name the same job or test as the failure: what the prompt lists (task 2077).
fn related_tasks(d: &Arc<Daemon>, task: TaskId, reason: &str, logs: &str) -> Vec<(u64, String)> {
    let Ok(w) = d.world() else { return vec![] };
    let Some(me) = w.tasks.get(&task) else {
        return vec![];
    };
    let own = crate::proposals::self_project(d).map(|(id, _)| id);
    let now = now_ms();
    let flat: Vec<(u64, String, String)> = w
        .tasks
        .values()
        .filter(|t| match t.state {
            State::Canceled | State::Failed => false,
            State::Landed => t.state_entered_at.0 >= now.saturating_sub(14 * 86_400_000),
            _ => true,
        })
        .filter(|t| t.project == me.project || Some(t.project) == own)
        .map(|t| {
            let title = format!("{} [{}]", t.title, mason_store::state_name(t.state));
            (t.id.0, title, t.body.clone())
        })
        .collect();
    let mut flat = flat;
    flat.sort_by_key(|(n, _, _)| std::cmp::Reverse(*n));
    let mut found = crate::diagcause::related(&flat, &needles(&[reason, logs]), &[task.0]);
    found.truncate(10);
    found
}

/// Open tasks as `(number, project name, title, body)`, for marking duplicates on a card.
pub fn open_tasks(d: &Daemon) -> Vec<(u64, String, String, String)> {
    let Ok(w) = d.world() else { return vec![] };
    w.tasks
        .values()
        .filter(|t| !matches!(t.state, State::Landed | State::Canceled | State::Failed))
        .map(|t| {
            (
                t.id.0,
                d.project(t.project).map_or(String::new(), |p| p.id.clone()),
                t.title.clone(),
                t.body.clone(),
            )
        })
        .collect()
}

/// The open task a `file_task` action of an option duplicates, by the `similar` rule.
fn likely_duplicate(o: &Value, open: &[(u64, String, String, String)]) -> Option<u64> {
    let act = option_action(o);
    let one = |x: &Value| -> Option<u64> {
        if x["action"] != "file_task" {
            return None;
        }
        let (title, body) = (
            x["title"].as_str().unwrap_or(""),
            x["body"].as_str().unwrap_or(""),
        );
        let proj = x["project"].as_str().unwrap_or("");
        open.iter()
            .find(|(_, p, t, b)| {
                (proj.is_empty() || p == proj) && mason_core::proposal::similar(title, body, t, b)
            })
            .map(|o| o.0)
    };
    if act["action"] == "compound" {
        act["actions"].as_array()?.iter().find_map(one)
    } else {
        one(&act)
    }
}

/// Do what a diagnosis says. `auto`: the daemon does it by itself; otherwise it is the owner's.
pub fn apply_args(
    d: &Arc<Daemon>,
    task: u64,
    verdict: &str,
    a: &Value,
    auto: bool,
) -> Result<String, String> {
    apply_args_by(d, task, verdict, a, (!auto).then_some(Actor::Owner))
}

/// [`apply_args`] with who answered: `None` is the daemon on its own, `Some` an answer to a card.
/// Only the owner's answer files a ticket as the owner's (task 2515).
pub fn apply_args_by(
    d: &Arc<Daemon>,
    task: u64,
    verdict: &str,
    a: &Value,
    by: Option<Actor>,
) -> Result<String, String> {
    let auto = by.is_none();
    let s = |k: &str| {
        a[k].as_str()
            .map(str::to_string)
            .filter(|x| !x.trim().is_empty())
    };
    let retry = |to: Option<String>, message: Option<String>| {
        let latest = d
            .world()
            .map(|w| crate::http::latest_run(&w, TaskId(task)))
            .unwrap_or(0);
        crate::http::retry_task(
            d,
            task,
            crate::http::RetryAsk {
                to,
                seen: Some(latest),
                auto,
                message,
                // The owner applying a diagnosis is the owner's retry.
                forget_red: !auto,
                decided: by == Some(Actor::Owner),
                ..Default::default()
            },
        )
        .map(|(to, step)| format!("retried from `{step}` ({})", mason_store::state_name(to)))
        .map_err(|(_, e)| e.0["error"].as_str().unwrap_or("refused").to_string())
    };
    match verdict {
        "retry" => retry(s("step"), s("note")),
        "explore" => {
            let first = {
                let w = d.world().map_err(|e| e.to_string())?;
                let t = w.tasks.get(&TaskId(task)).ok_or("no such task")?;
                crate::jobs::first_step_in(d, t, State::Exploring)
            };
            retry(first, s("reason"))
        }
        "close" => {
            // A failed task has no step to close from: retry puts it in one, then it is closed.
            retry(None, None)?;
            let reason = format!(
                "{}: {}",
                s("kind").unwrap_or_default(),
                s("evidence").unwrap_or_default()
            );
            d.emit(EventKind::ClosedNoChange {
                task: TaskId(task),
                reason,
            })
            .map_err(|e| e.to_string())?;
            Ok("closed with no change".into())
        }
        "cancel" => {
            d.emit(EventKind::Canceled {
                task: TaskId(task),
                delete_branch: false,
            })
            .map_err(|e| e.to_string())?;
            Ok("canceled".into())
        }
        // Several actions of one option, in order; the first that fails stops the rest.
        "compound" => {
            let mut said: Vec<String> = vec![];
            let mut filed: Option<u64> = None;
            let names: Vec<String> = a["actions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|x| x["action"].as_str().unwrap_or("none").to_string())
                .collect();
            let all: Vec<Value> = a["actions"].as_array().cloned().unwrap_or_default();
            // The retry after a `wait_for` is stored with the wait, not applied now (#2744).
            let held = crate::diagcause::held_after_wait(&all);
            for (i, act) in all.iter().enumerate() {
                let name = names[i].as_str();
                if held.as_ref().is_some_and(|h| h.0 == i) {
                    continue;
                }
                let mut act = act.clone();
                if act["diagnosis"].is_null() {
                    act["diagnosis"] = a["diagnosis"].clone();
                }
                // A fix the option waits on is filed as a blocker: a plain proposal cannot be
                // waited for, and the pipeline files this one by itself (decision 4803).
                if name == "file_task"
                    && auto
                    && all
                        .iter()
                        .any(|x| x["action"] == "wait_for" && x["task"].is_null())
                {
                    act["blocks_task"] = json!(true);
                }
                if name == "wait_for" {
                    if let Some((_, then)) = &held {
                        act["then"] = then.clone();
                    }
                }
                // A wait that names no task waits for the task filed just before it.
                if name == "wait_for" && act["task"].is_null() {
                    act["task"] = json!(filed);
                }
                let out = match apply_args_by(d, task, name, &act, by) {
                    Ok(out) => out,
                    Err(why) => return Err(compound_refusal(&said, &names[i..], &why)),
                };
                if name == "file_task" {
                    filed = crate::diagcause::filed_number(&out);
                }
                said.push(out);
            }
            Ok(said.join(" | "))
        }
        // A change in the task's own branch, made by a session of its own (task 1111).
        "repair" => crate::recovery::repair(d, task, a, auto, None),
        "unblock" | "release_holder" => crate::health::act(
            d,
            verdict,
            task,
            s("reason")
                .or_else(|| s("summary"))
                .as_deref()
                .unwrap_or(""),
            !auto,
        ),
        "file_task" => match crate::diagcause::file_task(d, task, a, by == Some(Actor::Owner)) {
            // The ticket exists already: wait on it instead, and let the rest of the option run.
            Err(why) => match duplicate_in(&why) {
                Some(n) => {
                    let mut wait = json!({"task": n});
                    wait["diagnosis"] = a["diagnosis"].clone();
                    let out = crate::diagcause::wait_for(d, task, &wait)
                        .map_err(|e| format!("{why}; and waiting on #{n} failed: {e}"))?;
                    Ok(format!(
                        "#{n} already covers it; waiting on it instead of filing ({out})"
                    ))
                }
                None => Err(why),
            },
            ok => ok,
        },
        "apply_patch" => crate::second_stage::apply_patch(d, task, a),
        "land_now" => crate::diagcause::land_now(d, task, a, by),
        "wait_for" => crate::diagcause::wait_for_by(d, task, a, by),
        "open_session" => crate::diagcause::open_session(d, task, a),
        _ => Err("this diagnosis has nothing to apply: decide yourself, or dismiss it".into()),
    }
}

/// The refusal of a compound option that failed part-way: why, then what ran and what did not.
/// `not_done` starts with the action that failed. An option that failed at its first action has
/// nothing done, and the text is the failure alone (as for a single action).
pub fn compound_refusal(done: &[String], not_done: &[String], why: &str) -> String {
    if done.is_empty() {
        return why.to_string();
    }
    format!(
        "{why} (done: {}; not done: {})",
        done.join(" | "),
        not_done.join(", ")
    )
}

/// An owner's decision on a pending diagnosis is checked and carried out under this, so two sent
/// together cannot both pass.
static DECIDE_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Hold this from reading a pending diagnosis until its new status is written.
pub fn decide_gate() -> std::sync::MutexGuard<'static, ()> {
    DECIDE_GATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Refuse unless the row is pending now: the caller may have read it before it held the gate.
fn still_pending(d: &Daemon, row: &DiagnosisRow) -> Result<(), String> {
    let now = d
        .store
        .diagnoses(Some(row.task))
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|r| r.id == row.id)
        .map_or_else(|| "gone".to_string(), |r| r.status);
    if now != "pending" {
        return Err(format!("diagnosis #{} is {now}", row.id));
    }
    Ok(())
}

/// Whether a row is a cause diagnosis (s1176): one card for the tasks it lists.
pub fn is_cause(r: &DiagnosisRow) -> bool {
    r.args.contains("\"kind\":\"cause\"")
}

/// The newest pending diagnosis among a task's `rows` that speaks of the failure it is in now.
/// A cause's card is served by [`crate::diagcause::open_card_of`], to every task it lists.
pub fn pending_in<'a>(rows: &'a [DiagnosisRow], t: &Task) -> Option<&'a DiagnosisRow> {
    rows.iter().rev().find(|r| {
        r.status == "pending"
            && !is_cause(r)
            && (still_needs_you(Some(t), r.at_ms) || (is_health(r) && t.state == State::Proposed))
    })
}

/// Whether a row is a health session's card (decision 4806), which hangs on a proposed task.
pub fn is_health(r: &DiagnosisRow) -> bool {
    r.verdict == crate::health::KIND
}

/// The pending card a task holds: its own diagnosis', or the cause card that lists it.
pub fn pending_for(d: &Daemon, t: &Task) -> Option<DiagnosisRow> {
    let rows = d.store.diagnoses(Some(t.id.0)).ok()?;
    pending_in(&rows, t)
        .cloned()
        .or_else(|| crate::diagcause::open_card_of(d, t))
}

/// The decision card a diagnosis stored, with its hash. The hash covers the diagnosis id, so an
/// answer to a superseded diagnosis' card is stale even when the words are the same. An older row
/// has no card.
pub fn row_card(r: &DiagnosisRow) -> Option<(Card, String)> {
    let card = Card::from_json(&serde_json::from_str::<Value>(&r.card).ok()?)?;
    let hash = mason_adapter_api::card::hash(&format!("diagnosis:{}\n{}", r.id, r.card));
    Some((card, hash))
}

/// The pending diagnosis whose card a failed task holds.
pub fn pending_card(d: &Daemon, t: &Task) -> Option<DiagnosisRow> {
    if !crate::diagcause::serves(t) {
        return None;
    }
    pending_for(d, t).filter(|r| row_card(r).is_some())
}

/// The `open_session` action of option `option` (1-based) of the card `t` waits on, with the
/// diagnosis' id, when that option also has owner steps: its help chat is that session (task
/// 2514). `None` for any other option.
pub fn help_action(d: &Daemon, t: &Task, option: usize) -> Option<(u64, Value)> {
    let row = pending_card(d, t)?;
    let card: Value = serde_json::from_str(&row.card).ok()?;
    let o = card["options"].get(option.checked_sub(1)?)?;
    if o["owner_steps"].as_array().is_none_or(|l| l.is_empty()) {
        return None;
    }
    let act = &o["action"];
    let found = if act["action"] == "open_session" {
        Some(act.clone())
    } else if act["action"] == "compound" {
        act["actions"]
            .as_array()?
            .iter()
            .find(|x| x["action"] == "open_session")
            .cloned()
    } else {
        None
    }?;
    Some((row.id, found))
}

/// Carry out the owner's answer to a diagnosis card and mark the row. `picked` is an option's
/// index: its action runs and the row is `applied`. `None` means `words` are the owner's own: a
/// retry from the default step with them as the message, and the row is `answered`. `context` goes
/// into the note or reason the next agent gets (a `cancel` has neither); it is never read for an
/// option or an action. The caller holds [`decide_gate`].
pub fn answer_card(
    d: &Arc<Daemon>,
    row: &DiagnosisRow,
    picked: Option<usize>,
    words: &str,
    context: Option<&str>,
    by: Actor,
) -> Result<(), String> {
    use crate::attention::with_context;
    still_pending(d, row)?;
    // The help chat of the picked option answers by working, not by Done (task 2514).
    if let Some(i) = picked {
        let working =
            crate::ownersteps::help_session(d, TaskId(row.task), row.id, Some(i + 1), None)
                .is_some_and(|s| s.state == "working");
        if working {
            return Err("the help chat is still replying".into());
        }
    }
    // A blocker's state may have changed since the card was written: carry out the card as it is
    // now, or say that it changed (task 2725).
    let fresh = refresh_card(d, row);
    let row = match &fresh {
        Some(r) if picked.is_some() => {
            let n = |r: &DiagnosisRow| {
                serde_json::from_str::<Value>(&r.card)
                    .map_or(0, |c| c["options"].as_array().map_or(0, Vec::len))
            };
            if n(r) != n(row) {
                return Err("the options changed because a task they wait for moved on; look at the card again".into());
            }
            r
        }
        Some(r) => r,
        None => row,
    };
    if is_health(row) {
        return answer_health(d, row, picked, words, context);
    }
    let (verdict, args, status) = match picked {
        Some(i) => {
            let card: Value = serde_json::from_str(&row.card).map_err(|e| e.to_string())?;
            let mut args = card["options"][i]["action"].clone();
            let verdict = args["action"].as_str().unwrap_or("none").to_string();
            let told = match verdict.as_str() {
                "retry" => Some("note"),
                "explore" => Some("reason"),
                "close" => Some("evidence"),
                _ => None,
            };
            if let (Some(key), Some(_)) = (told, context) {
                let text = with_context(args[key].as_str().unwrap_or(""), context);
                args[key] = json!(text);
            }
            // A compound option: the task-moving action in it is the one that is told (task 2514).
            if let (true, Some(_), Some(list)) = (
                verdict == "compound",
                context,
                args["actions"].as_array_mut(),
            ) {
                for act in list {
                    let key = match act["action"].as_str() {
                        Some("retry") => "note",
                        Some("explore") => "reason",
                        Some("close") => "evidence",
                        _ => continue,
                    };
                    let text = with_context(act[key].as_str().unwrap_or(""), context);
                    act[key] = json!(text);
                }
            }
            (verdict, args, "applied")
        }
        None => (
            "retry".to_string(),
            json!({"note": with_context(words, context)}),
            "answered",
        ),
    };
    if let Err(why) = carry_out(d, row, &verdict, args, Some(by)) {
        // The card stays pending; what was refused is stored on it for the monitors.
        store_refusal(d, row, Some(&why));
        return Err(why);
    }
    store_refusal(d, row, None);
    // For the challenger's report (task 2272): did the owner choose the recommendation?
    crate::challenge::note_answer(d, row, picked);
    d.store
        .set_diagnosis_status(row.id, status, now_ms())
        .map_err(|e| e.to_string())?;
    d.poke();
    Ok(())
}

/// An answer to a health card is a decision on record: nothing runs, and the task that carried
/// the card is canceled.
fn answer_health(
    d: &Arc<Daemon>,
    row: &DiagnosisRow,
    picked: Option<usize>,
    words: &str,
    context: Option<&str>,
) -> Result<(), String> {
    let label = picked.and_then(|i| {
        let card: Value = serde_json::from_str(&row.card).ok()?;
        card["options"][i]["label"].as_str().map(String::from)
    });
    let said = crate::attention::with_context(label.as_deref().unwrap_or(words), context);
    d.emit(EventKind::Canceled {
        task: TaskId(row.task),
        delete_branch: false,
    })
    .map_err(|e| e.to_string())?;
    let session = serde_json::from_str::<Value>(&row.args)
        .ok()
        .and_then(|a| a["session"].as_u64());
    let _ = d.store.add_health("answered", "", session, &said, now_ms());
    d.store
        .set_diagnosis_status(
            row.id,
            if picked.is_some() {
                "applied"
            } else {
                "answered"
            },
            now_ms(),
        )
        .map_err(|e| e.to_string())?;
    d.poke();
    Ok(())
}

/// Put the refusal of the last answer into the row's args (`last_refusal`), or clear it. A row
/// whose args are not an object is left alone.
fn store_refusal(d: &Daemon, row: &DiagnosisRow, why: Option<&str>) {
    let Ok(mut a) = serde_json::from_str::<Value>(&row.args) else {
        return;
    };
    // The row as read may be older than the stored args: read them again.
    if let Some(now) = d
        .store
        .diagnoses(Some(row.task))
        .ok()
        .and_then(|rows| rows.into_iter().find(|r| r.id == row.id))
        .and_then(|r| serde_json::from_str::<Value>(&r.args).ok())
    {
        a = now;
    }
    let Some(obj) = a.as_object_mut() else {
        return;
    };
    match why {
        Some(text) => {
            obj.insert("last_refusal".into(), json!({"at": now_ms(), "text": text}));
        }
        None => {
            if obj.remove("last_refusal").is_none() {
                return;
            }
        }
    }
    let _ = d.store.set_diagnosis_args(row.id, &a.to_string());
}

/// The refusal the last answer to this card met, if the card still holds it.
pub fn last_refusal(row: &DiagnosisRow) -> Option<String> {
    let a: Value = serde_json::from_str(&row.args).ok()?;
    a["last_refusal"]["text"].as_str().map(str::to_string)
}

/// Carry out what the owner chose: a cause's card acts on every task it lists, any other on its
/// task.
fn carry_out(
    d: &Arc<Daemon>,
    row: &DiagnosisRow,
    verdict: &str,
    mut args: Value,
    by: Option<Actor>,
) -> Result<String, String> {
    args["diagnosis"] = json!(row.id);
    if is_cause(row) {
        let tasks = crate::diagcause::tasks_of(row);
        return crate::diagcause::apply_all(d, row, &tasks, verdict, &args, by);
    }
    apply_args_by(d, row.task, verdict, &args, by)
}

/// The row with its options made right for the state of the tasks they wait for, stored and with
/// its card rebuilt; `None` when nothing changed (task 2725).
pub fn refresh_card(d: &Arc<Daemon>, row: &DiagnosisRow) -> Option<DiagnosisRow> {
    if !row.args.contains("wait_for") {
        return None;
    }
    // The row as read may be older than the stored one.
    let row = d
        .store
        .diagnoses(Some(row.task))
        .ok()?
        .into_iter()
        .find(|r| r.id == row.id)
        .unwrap_or_else(|| row.clone());
    let a: Value = serde_json::from_str(&row.args).ok()?;
    let w = d.world().ok()?;
    let (fixed, changed) =
        crate::diagcause::fix_options(row.task, &a, &w, &|t| crate::diagcause::can_queue(d, t));
    drop(w);
    if !changed {
        return None;
    }
    let open = open_tasks(d);
    let card = build_card_with(row.id, row.task, &fixed, &open)?.to_string();
    d.store
        .set_diagnosis_args(row.id, &fixed.to_string())
        .ok()?;
    d.store.set_diagnosis_card(row.id, &card).ok()?;
    let mut r = row;
    r.args = fixed.to_string();
    r.card = card;
    Some(r)
}

/// Rebuild every pending card whose `wait_for` target changed state (alongside `pass_waits`).
pub fn refresh_pending_cards(d: &Arc<Daemon>) {
    for r in d.store.diagnoses(None).unwrap_or_default() {
        if r.status == "pending" && r.args.contains("wait_for") && !r.card.is_empty() {
            let _ = refresh_card(d, &r);
        }
    }
}

/// Carry out option `i` of the row's card as it is written. The caller holds [`decide_gate`].
pub(crate) fn carry_out_option(
    d: &Arc<Daemon>,
    row: &DiagnosisRow,
    i: usize,
    by: Option<Actor>,
) -> Result<String, String> {
    let card: Value = serde_json::from_str(&row.card).map_err(|e| e.to_string())?;
    let args = card["options"][i]["action"].clone();
    let verdict = args["action"].as_str().unwrap_or("none").to_string();
    carry_out(d, row, &verdict, args, by)
}

/// The owner's choice of another option (0-based) of a card the pipeline applied, within
/// [`crate::owner_wait::OFFER_MS`]: what the applied one did is taken back where it can be (its
/// tickets, its wait), and the option acts on the task as it is now (decision 4803).
pub fn choose(d: &Arc<Daemon>, row: &DiagnosisRow, i: usize) -> Result<String, String> {
    let _gate = decide_gate();
    let row = d
        .store
        .diagnoses(Some(row.task))
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|r| r.id == row.id)
        .ok_or_else(|| format!("diagnosis #{} is gone", row.id))?;
    let a: Value = serde_json::from_str(&row.args).unwrap_or_default();
    if !crate::owner_wait::offered(&row, &a, now_ms()) {
        return Err(format!(
            "diagnosis #{} was not applied by the pipeline in the last day",
            row.id
        ));
    }
    if a["applied"]["option"].as_u64() == Some(i as u64) {
        return Err("that option is already applied by the pipeline".into());
    }
    let (card, _) = row_card(&row).ok_or("the diagnosis has no card")?;
    if i >= card.options.len() {
        return Err(format!("there is no option {}", i + 1));
    }
    let stored: Value = serde_json::from_str(&row.card).map_err(|e| e.to_string())?;
    let act = &stored["options"][i]["action"];
    let keep: Vec<String> = act["actions"]
        .as_array()
        .map_or_else(|| vec![act], |l| l.iter().collect())
        .into_iter()
        .filter_map(|x| x["title"].as_str().map(String::from))
        .collect();
    let tasks = if is_cause(&row) {
        crate::diagcause::tasks_of(&row)
    } else {
        vec![row.task]
    };
    let said = a["applied"]["said"].as_str().unwrap_or_default();
    let mut done = crate::owner_wait::undo(d, &tasks, said, &keep);
    match carry_out_option(d, &row, i, Some(Actor::Owner)) {
        Ok(what) => done.push(what),
        Err(why) if done.is_empty() => return Err(why),
        Err(why) => return Err(format!("{why} (already done: {})", done.join(", "))),
    }
    crate::owner_wait::set_arg(d, row.id, "applied_by", json!("owner"));
    crate::challenge::note_answer(d, &row, Some(i));
    d.store
        .set_diagnosis_status(row.id, "applied", now_ms())
        .map_err(|e| e.to_string())?;
    d.poke();
    Ok(done.join(" | "))
}

/// Apply a pending diagnosis the owner chose.
pub fn apply(d: &Arc<Daemon>, row: &DiagnosisRow) -> Result<String, String> {
    let _gate = decide_gate();
    still_pending(d, row)?;
    let fresh = refresh_card(d, row);
    let row = fresh.as_ref().unwrap_or(row);
    let a: Value = serde_json::from_str(&row.args).unwrap_or(json!({}));
    let (verdict, args) = recommended(&a);
    let r = carry_out(d, row, &verdict, args, Some(Actor::Owner))?;
    let _ = d.store.set_diagnosis_status(row.id, "applied", now_ms());
    Ok(r)
}

pub fn dismiss(d: &Arc<Daemon>, row: &DiagnosisRow) -> Result<(), String> {
    let _gate = decide_gate();
    still_pending(d, row)?;
    d.store
        .set_diagnosis_status(row.id, "dismissed", now_ms())
        .map_err(|e| e.to_string())?;
    d.poke();
    Ok(())
}

/// Whether a pending diagnosis still needs the owner (s359): its task is failed, and has been
/// since before the diagnosis was written. A task that was retried, landed, was canceled or
/// failed again since has moved on, and the diagnosis speaks of a failure that is gone.
fn still_needs_you(task: Option<&Task>, diagnosed_ms: u64) -> bool {
    task.is_some_and(|t| t.state == State::Failed && t.state_entered_at.0 <= diagnosed_ms)
}

/// The alerts for pending diagnoses: one each, until applied or dismissed, or until the
/// task has moved on from the failure it diagnosed.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let Ok(w) = d.world() else {
        return vec![];
    };
    d.store
        .diagnoses(None)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.status == "pending" && !is_cause(r))
        .filter(|r| still_needs_you(w.tasks.get(&TaskId(r.task)), r.at_ms))
        .map(|r| {
            (
                format!("diagnosis:{}", r.id),
                "needs_you".to_string(),
                pending_notice(&r),
            )
        })
        .chain(crate::diagcause::alerts(d))
        .chain(crate::deferred::alerts(d))
        .chain(no_verdict_alert(
            &d.store.diagnoses(None).unwrap_or_default(),
        ))
        .chain(crate::recovery::alerts(d))
        .chain(crate::diagproblem::alerts(d))
        .chain(crate::suiteproblem::alerts(d))
        .chain(applied_alerts(d))
        .collect()
}

/// A pending diagnosis' notice line. An older row has no card to answer, only to apply or dismiss.
fn pending_notice(r: &DiagnosisRow) -> String {
    let how = if row_card(r).is_some() {
        format!(
            "To decide, answer it on the task page or with `mason task answer {} <option>`",
            r.task
        )
    } else {
        format!("`mason task diagnosis {} apply|dismiss {}`", r.task, r.id)
    };
    format!("{}. {how}", row_text(r))
}

/// How long an alert says what a diagnosis applied by itself.
const APPLIED_ALERT_MS: u64 = 3_600_000;

/// For a compound option applied by itself, what it filed and retried.
fn did_text(r: &DiagnosisRow) -> String {
    let a: Value = serde_json::from_str(&r.args).unwrap_or(json!({}));
    match file_and_retry(&a) {
        Some(_) => {
            let filed = a["actions"].as_array().map_or(0, |l| {
                l.iter().filter(|x| x["action"] == "file_task").count()
            });
            format!(". Done: filed {filed} ticket(s) as proposed and retried the task")
        }
        None => String::new(),
    }
}

/// What MASON did with a red base's card; `None` for one the owner answered.
fn problem_applied_text(r: &DiagnosisRow) -> Option<String> {
    let a: Value = serde_json::from_str(&r.args).ok()?;
    if a["answered"]["by"] != "mason" {
        return None;
    }
    let tasks: Vec<String> = a["fixed"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .map(|t| format!("#{t}"))
        .collect();
    let fix = if tasks.is_empty() {
        String::new()
    } else {
        format!(". Fixing: {}", tasks.join(", "))
    };
    Some(format!(
        "{}: the red base, {}{fix}",
        a["project"].as_str().unwrap_or_default(),
        a["answered"]["option"].as_str().unwrap_or_default()
    ))
}

/// What the owner reads of a card the pipeline applied without waiting: the option, and the ones
/// still offered.
fn offer_text(r: &DiagnosisRow, a: &Value) -> Option<String> {
    let (card, _) = row_card(r)?;
    let taken = a["applied"]["option"].as_u64()? as usize;
    let others: Vec<String> = card
        .options
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != taken)
        .map(|(i, o)| format!("{}. {}", i + 1, o.label))
        .collect();
    let (who, how) = match crate::diagproblem::key_of_row(r) {
        Some(key) => {
            let project = a["project"].as_str().unwrap_or_default();
            (
                format!("{project}: {key}"),
                format!("`mason project answer {project} {key} <option>`"),
            )
        }
        None => (
            format!("Task #{}", r.task),
            format!("`mason task diagnosis {} option {} <option>`", r.task, r.id),
        ),
    };
    Some(format!(
        "{who}. Diagnosis #{}: applied: {}. Still offered for 24 h with {how}: {}",
        r.id,
        a["applied"]["label"].as_str().unwrap_or_default(),
        others.join(" / ")
    ))
}

/// One alert for each diagnosis the daemon applied by itself in the last hour (a day for one the
/// owner may still change), naming what it did.
fn applied_alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let now = now_ms();
    d.store
        .diagnoses(None)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.status == "applied")
        .filter_map(|r| {
            let a: Value = serde_json::from_str(&r.args).unwrap_or_default();
            if crate::owner_wait::offered(&r, &a, now) {
                return Some((
                    format!("diagnosis-applied:{}", r.id),
                    "environment".to_string(),
                    offer_text(&r, &a)?,
                ));
            }
            if now.saturating_sub(r.decided_ms) >= APPLIED_ALERT_MS || a["applied_by"] == "pipeline"
            {
                return None;
            }
            let text = match crate::diagproblem::key_of_row(&r) {
                // A problem card is answered after it is written; its row says by whom.
                Some(_) => problem_applied_text(&r)?,
                // One the daemon applied was decided as it was written; the owner's came later.
                None if r.decided_ms == r.at_ms => {
                    format!("{}{}", row_text(&r), did_text(&r))
                }
                None => return None,
            };
            Some((
                format!("diagnosis-applied:{}", r.id),
                "environment".to_string(),
                format!("Applied by itself: {text}"),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use mason_adapter_api::AgentEvent;
    use std::sync::{Arc, Mutex};

    fn writer_in(dir: &std::path::Path) -> Arc<Mutex<crate::diagview::Writer>> {
        Arc::new(Mutex::new(crate::diagview::Writer::new(dir)))
    }

    #[test]
    fn a_diagnosis_session_appends_its_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let seen = Arc::new(Mutex::new(0usize));
        let s2 = seen.clone();
        let hook = crate::diagview::sink(
            writer_in(dir.path()),
            Arc::new(move |_| *s2.lock().unwrap() += 1),
        );
        hook(&AgentEvent::Text("I will read the log".into()));
        hook(&AgentEvent::Model("opus".into()));
        hook(&AgentEvent::ToolCall {
            name: "Read".into(),
            summary: "build.log".into(),
        });
        hook(&AgentEvent::ToolError {
            tool: "Bash".into(),
            command: "cargo".into(),
            exit: Some(101),
            line: "error[E0308]".into(),
        });
        let lines = crate::diagview::read_lines(dir.path());
        let kinds: Vec<(&str, u64)> = lines.iter().map(|l| (l.kind.as_str(), l.id)).collect();
        assert_eq!(kinds, [("agent", 1), ("tool", 2), ("tool", 3)]);
        assert_eq!(lines[1].text, "Read: build.log");
        assert!(lines[2].text.contains("exit 101"));
        assert_eq!(*seen.lock().unwrap(), 3);
        // One JSON line per event in the file, appended.
        let raw = std::fs::read_to_string(dir.path().join("transcript.jsonl")).unwrap();
        assert_eq!(raw.lines().count(), 3);
    }

    #[test]
    fn transcript_tool_output_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let hook = crate::diagview::sink(writer_in(dir.path()), Arc::new(|_| {}));
        let big = format!(
            "HEAD-MARK{}TAIL-MARK",
            "x".repeat(5 * crate::diagview::TOOL_MAX)
        );
        hook(&AgentEvent::ToolCall {
            name: "Bash".into(),
            summary: big,
        });
        let lines = crate::diagview::read_lines(dir.path());
        assert_eq!(lines.len(), 1);
        let t = &lines[0].text;
        assert!(t.len() <= crate::diagview::TOOL_MAX + 100, "{}", t.len());
        assert!(t.starts_with("Bash: HEAD-MARK") && t.ends_with("TAIL-MARK"));
        assert!(t.contains("bytes dropped"));
    }

    #[test]
    fn diagnose_model_is_the_preferred_providers_only() {
        use crate::config::Provider;
        let mut p =
            crate::config::parse_project("p", "path=\"/r\"\nbase=\"m\"\ntest=\"t\"\n").unwrap();
        p.diagnose_model = Some("opus".into());
        p.diagnose_repeat_model = Some("opus".into());
        let dir = std::env::temp_dir();
        let wt = std::path::Path::new("/w");
        let own = crate::tiermap::effective(&dir, Provider::Claude, "");
        assert_eq!(
            session_spec("t", wt, &p, &own, Provider::Claude)
                .0
                .model
                .as_deref(),
            Some("opus")
        );
        let other = crate::tiermap::effective(&dir, Provider::Codex, "");
        assert_ne!(
            session_spec("t", wt, &p, &other, Provider::Codex)
                .0
                .model
                .as_deref(),
            Some("opus")
        );
        assert_ne!(
            repeat_session_spec("t", wt, &p, &other, Provider::Codex)
                .0
                .model
                .as_deref(),
            Some("opus")
        );
    }

    use mason_adapters::runner::FailReason;

    #[test]
    fn a_batch_failure_quotes_that_batchs_red_log_and_keeps_a_copy() {
        let root = tempfile::tempdir().unwrap();
        let (batch, task) = (root.path().join("batches/7"), root.path().join("t/3"));
        std::fs::create_dir_all(&batch).unwrap();
        std::fs::create_dir_all(&task).unwrap();
        std::fs::write(batch.join("b7-r1-ok.log"), "all good\n").unwrap();
        std::fs::write(batch.join("b7-r1-ok.exit"), "0\n").unwrap();
        std::fs::write(
            batch.join("b7-r1-red.log"),
            "test a::b FAILED\nthe real error\n",
        )
        .unwrap();
        std::fs::write(batch.join("b7-r1-red.exit"), "101\n").unwrap();
        std::fs::write(batch.join("b7-r1-red.where"), "marmot\n").unwrap();
        // The task's own newest log is another, passing one.
        std::fs::write(task.join("clippy.log"), "clippy passed\n").unwrap();
        assert_eq!(
            super::batch_in_reason("landing failed: batch #7 was red"),
            Some(7)
        );
        assert_eq!(super::batch_in_reason("no batch here"), None);
        let text = super::batch_red_tails(&batch, &task, 7, 6, 12);
        assert!(
            text.contains("the real error") && text.contains("marmot"),
            "{text}"
        );
        assert!(
            !text.contains("all good") && !text.contains("clippy passed"),
            "{text}"
        );
        assert!(task.join("batch-7/b7-r1-red.log").exists());
        assert!(task.join("batch-7/b7-r1-red.where").exists());
    }

    fn none_row(id: u64, args: &str) -> DiagnosisRow {
        DiagnosisRow {
            id,
            task: id,
            at_ms: id,
            verdict: "none".into(),
            args: args.into(),
            status: "none".into(),
            decided_ms: 0,
            card: String::new(),
            failed_at: 0,
        }
    }

    #[test]
    fn the_end_of_a_session_is_named() {
        assert_eq!(end_name(&StepEnd::Failed(FailReason::Timeout)), "deadline");
        assert_eq!(
            end_name(&StepEnd::Failed(FailReason::NoResult { nudges: 2 })),
            "no_submission"
        );
        assert_eq!(
            end_name(&StepEnd::Failed(FailReason::Crash { detail: "x".into() })),
            "crash: x"
        );
    }

    #[test]
    fn three_sessions_in_a_row_without_a_verdict_raise_one_alert() {
        let rows = vec![
            none_row(1, r#"{"end":"deadline"}"#),
            none_row(2, r#"{"end":"no_submission"}"#),
        ];
        assert!(no_verdict_alert(&rows).is_none());
        let mut rows = rows;
        rows.push(none_row(3, "{}"));
        let (key, _, text) = no_verdict_alert(&rows).expect("an alert");
        assert_eq!(key, "diagnosis-no-verdict:3");
        assert!(
            text.contains("deadline") && text.contains("not recorded"),
            "{text}"
        );
        let mut ok = none_row(4, "{}");
        ok.verdict = "retry".into();
        rows.push(ok);
        assert!(
            no_verdict_alert(&rows).is_none(),
            "a verdict ends the streak"
        );
    }

    #[test]
    fn the_stall_handoff_asks_for_cause_and_evidence() {
        let src = include_str!("diagnose.rs");
        assert!(src.contains("also needs `cause` and"));
    }
    use super::*;

    #[test]
    fn a_diagnosis_needs_you_only_while_its_task_is_still_in_the_failure_it_diagnosed() {
        // 2026-11-14: the monitor kept speaking diagnoses of tasks that had been retried,
        // landed or canceled since (#197, #211, #213...) (s359).
        let mut t = Task {
            approved_text: None,
            id: TaskId(197),
            project: ProjectId(1),
            title: String::new(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            enqueued_at: Timestamp(0),
            state_entered_at: Timestamp(1_000),
            state: State::Failed,
            activity: Activity::Idle,
            landed: None,
            explored: false,
            blockers: Default::default(),
            needed: Default::default(),
            not_before: None,
            paused: false,
            failures: 1,
            attempts: Default::default(),
            decision: None,
            cancel_keeps_branch: false,
            failure: None,
            failure_class: None,
            failure_cause: None,
            def: String::new(),
            step: String::new(),
            step_attempts: Default::default(),
            route: None,
            explore_returns: 0,
            approved: false,
            force_explore: false,
            refine: None,
            split_into: vec![],
            started_at: None,
            state_log: vec![],
        };
        assert!(still_needs_you(Some(&t), 2_000), "failed, diagnosed after");
        assert!(
            !still_needs_you(Some(&t), 500),
            "failed again since the diagnosis"
        );
        t.state = State::Testing;
        assert!(!still_needs_you(Some(&t), 2_000), "retried");
        t.state = State::Landed;
        assert!(!still_needs_you(Some(&t), 2_000), "landed");
        assert!(!still_needs_you(None, 2_000), "no such task");
    }

    fn facts(is_self: bool, class: FailClass, verdict: &str) -> Facts<'_> {
        Facts {
            is_self,
            class,
            verdict,
            no_code_change: false,
            applied_recently: false,
            auto_retry_pending: false,
            card_only: false,
            repaired_before: false,
            red_base_safe: false,
            // Most tests below are about the other rules; the new one has a test of its own.
            signature_retried: true,
        }
    }

    #[test]
    fn a_code_failure_retry_with_a_hint_is_applied_once_per_signature() {
        for is_self in [true, false] {
            let mut f = facts(is_self, FailClass::Code, "retry");
            f.signature_retried = false;
            assert_eq!(decide(f), Action::Apply, "the first of its signature");
            f.signature_retried = true;
            assert_eq!(decide(f), Action::Card, "the second goes to the owner");
            let mut other = facts(is_self, FailClass::Code, "explore");
            other.signature_retried = false;
            assert_eq!(decide(other), Action::Card, "only a retry");
        }
        let applied = |sig: &str, status: &str| DiagnosisRow {
            status: status.into(),
            verdict: "retry".into(),
            args: json!({"signature": sig}).to_string(),
            ..row(1)
        };
        assert!(retried_signature(&[applied("a", "applied")], "a"));
        assert!(!retried_signature(&[applied("a", "applied")], "b"));
        assert!(!retried_signature(&[applied("a", "pending")], "a"));
    }

    #[test]
    fn a_red_base_that_files_and_waits_applies_and_land_now_stays_a_card() {
        let card = |actions: Value| {
            json!({"cause": "base_red", "options": [
                {"label": "Fix the base", "recommended": true, "actions": actions},
                {"label": "Cancel", "recommended": false, "action": "cancel"}]})
        };
        let file = json!({"action": "file_task", "project": "p", "title": "t", "body": "b"});
        let wait = json!({"action": "wait_for"});
        let land = json!({"action": "land_now"});
        assert_eq!(
            red_base_plan(&card(json!([file.clone(), wait.clone()]))),
            RedBase::Whole
        );
        match red_base_plan(&card(json!([file.clone(), wait.clone(), land.clone()]))) {
            RedBase::Split { safe, card } => {
                assert_eq!(safe.len(), 2);
                assert_eq!(card["options"][0]["actions"], json!([land.clone()]));
                assert_eq!(card["options"][0]["recommended"], false);
            }
            other => panic!("{other:?}"),
        }
        // Land now alone, or anything else beside the safe pair, keeps the whole card.
        assert_eq!(red_base_plan(&card(json!([land.clone()]))), RedBase::No);
        assert_eq!(
            red_base_plan(&card(json!([file.clone(), json!({"action": "cancel"})]))),
            RedBase::No
        );
        let mut other = card(json!([file, wait]));
        other["cause"] = json!("code_defect");
        assert_eq!(red_base_plan(&other), RedBase::No);
        // decide: the safe pair is applied, with no other fact needed.
        let mut f = facts(false, FailClass::Code, "compound");
        f.red_base_safe = true;
        assert_eq!(decide(f), Action::Apply);
        f.card_only = true;
        assert_eq!(
            decide(f),
            Action::Card,
            "the owner's own call is still a card"
        );
        let land_only = facts(false, FailClass::Code, "land_now");
        assert_eq!(
            decide(land_only),
            Action::Card,
            "land_now is never applied by itself"
        );
    }

    #[test]
    fn the_recommended_option_comes_first_and_the_rest_keep_their_order() {
        let a = json!({"options": [
            {"label": "a", "recommended": false},
            {"label": "b", "recommended": true},
            {"label": "c", "recommended": false}]});
        let labels: Vec<String> = recommended_first(a)["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["label"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(labels, ["b", "a", "c"]);
    }

    #[test]
    fn a_repair_is_applied_once_per_signature_and_never_when_the_owner_made_the_call() {
        let mut f = facts(false, FailClass::Code, "repair");
        assert_eq!(decide(f), Action::Apply);
        f.repaired_before = true;
        assert_eq!(
            decide(f),
            Action::Card,
            "a second failure may not repair again"
        );
        let mut f = facts(false, FailClass::Code, "repair");
        f.card_only = true;
        assert_eq!(
            decide(f),
            Action::Card,
            "an owner's rejection is a card only"
        );
        assert_eq!(
            decide(facts(false, FailClass::Code, "unblock")),
            Action::Apply
        );
    }

    #[test]
    fn a_retry_is_applied_by_itself_when_the_failure_was_not_the_code() {
        for is_self in [true, false] {
            assert_eq!(
                decide(facts(is_self, FailClass::Outside, "retry")),
                Action::Apply
            );
            // The retry loop has one coming: not a second.
            let mut f = facts(is_self, FailClass::Outside, "retry");
            f.auto_retry_pending = true;
            assert_eq!(decide(f), Action::Card);
            for v in ["explore", "close", "ask", "none"] {
                assert_eq!(decide(facts(is_self, FailClass::Outside, v)), Action::Card);
            }
        }
    }

    #[test]
    fn a_code_failure_retry_is_applied_only_when_no_code_change_is_needed() {
        for is_self in [true, false] {
            assert_eq!(
                decide(facts(is_self, FailClass::Code, "retry")),
                Action::Card,
                "without no_code_change, self or not"
            );
            let mut f = facts(is_self, FailClass::Code, "retry");
            f.no_code_change = true;
            assert_eq!(decide(f), Action::Apply);
            f.applied_recently = true;
            assert_eq!(decide(f), Action::Card, "once a day");
            for v in ["explore", "close", "ask", "none"] {
                let mut f = facts(is_self, FailClass::Code, v);
                f.no_code_change = true;
                assert_eq!(decide(f), Action::Card, "{v}");
            }
        }
    }

    #[test]
    fn the_retry_after_a_wait_is_held_and_stored_with_it() {
        let acts = vec![
            json!({"action": "file_task"}),
            json!({"action": "wait_for", "task": 9}),
            json!({"action": "retry", "step": "explore", "note": "X"}),
        ];
        let (i, then) = crate::diagcause::held_after_wait(&acts).unwrap();
        assert_eq!(i, 2);
        assert_eq!(
            then,
            json!({"action": "retry", "step": "explore", "note": "X"})
        );
        assert_eq!(
            crate::diagcause::then_words(&then),
            ", then retries from explore with the note"
        );
        // A retry before the wait runs now; a wait alone holds nothing.
        let before = vec![json!({"action": "retry"}), json!({"action": "wait_for"})];
        assert!(crate::diagcause::held_after_wait(&before).is_none());
        assert!(crate::diagcause::held_after_wait(&acts[..2]).is_none());
    }

    #[test]
    fn a_compound_refusal_names_what_ran_and_what_did_not() {
        let done = vec!["filed #5 in p".to_string()];
        let rest = vec!["wait_for".to_string(), "retry".to_string()];
        let text = compound_refusal(&done, &rest, "no such task");
        assert_eq!(
            text,
            "no such task (done: filed #5 in p; not done: wait_for, retry)"
        );
        // Nothing ran: the failure alone, as for a single action.
        assert_eq!(compound_refusal(&[], &rest, "no such task"), "no such task");
    }

    #[test]
    fn a_compound_of_file_task_and_retry_is_decided_as_the_retry() {
        let file = json!({"action": "file_task"});
        let retry = json!({"action": "retry", "no_code_change": true});
        let args = |acts: Value| json!({"action": "compound", "actions": acts});
        assert!(file_and_retry(&args(json!([file, retry]))).is_some());
        assert!(file_and_retry(&args(json!([retry]))).is_some());
        for other in ["explore", "land_now", "cancel", "repair"] {
            let o = json!({"action": other});
            assert!(
                file_and_retry(&args(json!([file, retry, o]))).is_none(),
                "{other}"
            );
        }
        assert!(file_and_retry(&args(json!([file, json!({"action": "explore"})]))).is_none());
        assert!(file_and_retry(&args(json!([file]))).is_none());
        assert!(file_and_retry(&args(json!([retry, retry]))).is_none());
        // decide sees "retry" for the first and "compound" for the rest.
        assert_eq!(
            decide(facts(false, FailClass::Outside, "retry")),
            Action::Apply
        );
        let mut f = facts(false, FailClass::Code, "retry");
        f.no_code_change = true;
        assert_eq!(decide(f), Action::Apply);
        f.applied_recently = true;
        assert_eq!(decide(f), Action::Card, "once a day");
        assert_eq!(
            decide(facts(false, FailClass::Code, "compound")),
            Action::Card
        );
        assert_eq!(
            decide(facts(false, FailClass::Outside, "compound")),
            Action::Card
        );
    }

    fn row(failed_at: u64) -> DiagnosisRow {
        DiagnosisRow {
            id: 1,
            task: 1,
            at_ms: 0,
            verdict: "none".into(),
            args: "{}".into(),
            status: "none".into(),
            decided_ms: 0,
            card: String::new(),
            failed_at,
        }
    }

    #[test]
    fn a_task_gets_six_sessions_and_no_more() {
        assert!(may_run(0) && may_run(5));
        assert!(!may_run(6) && !may_run(9));
        let rows: Vec<_> = (1..=5).map(|i| row(i * 100)).collect();
        assert!(budget(&rows, 600).is_ok(), "the sixth");
        let rows: Vec<_> = (1..=6).map(|i| row(i * 100)).collect();
        assert!(budget(&rows, 700).is_err(), "the seventh is refused");
    }

    #[test]
    fn one_failure_is_diagnosed_once_and_a_second_failure_gets_a_new_diagnosis() {
        let rows = vec![row(100)];
        assert!(budget(&rows, 100).is_err(), "the same failure");
        assert!(budget(&rows, 200).is_ok(), "failed again after a retry");
        assert!(budget(&[], 100).is_ok());
        // A row with no failure time (an older one) does not stand for any failure.
        assert!(budget(&[row(0)], 100).is_ok());
    }

    #[test]
    fn a_none_row_is_no_card_and_says_nothing_about_the_task() {
        let mut r = row(100);
        r.id = 182;
        r.task = 1232;
        r.args = json!({"ran_on": "model x"}).to_string();
        let said = "Diagnosis #182: the session ended without a verdict";
        assert_eq!(row_text(&r), said);
        assert_eq!(card_text(1232, 182, "none", &json!({})), said);
        assert!(row_card(&r).is_none());
        // A cause's row, which lists several tasks, says no more.
        r.args = json!({"kind": "cause", "tasks": [1, 2]}).to_string();
        assert_eq!(row_text(&r), said);
    }

    #[test]
    fn a_session_with_no_verdict_still_counts() {
        // `none` rows are rows: they are counted by the same budget.
        let mut r = row(100);
        r.verdict = "none".into();
        assert!(budget(&[r], 100).is_err());
    }

    #[test]
    fn a_running_mark_is_taken_once_and_given_back() {
        let m = RunMark::take("d1", 990_001).expect("first");
        m.ran_on("model x on high");
        assert_eq!(
            RUNNING
                .lock()
                .unwrap()
                .iter()
                .find(|r| r.0 == "d1" && r.1 == 990_001)
                .map(|r| r.3.clone()),
            Some("model x on high".into())
        );
        assert!(
            RunMark::take("d1", 990_001).is_none(),
            "refused while running"
        );
        // Another daemon's task with the same number is another task.
        let other = RunMark::take("d2", 990_001).expect("another daemon");
        drop(m);
        assert!(RunMark::take("d1", 990_001).is_some());
        drop(other);
    }

    fn submission(rec: &str) -> Value {
        let opt = |label: &str, action: &str, extra: Value| {
            let mut o = json!({"label": label, "action": action, "recommended": action == rec});
            for (k, v) in extra.as_object().unwrap() {
                o[k] = v.clone();
            }
            o
        };
        json!({"summary": "the fixture is gone", "no_code_change": false,
               "evidence_lines": ["error: no fixture"],
               "options": [
                   opt("Retry with the fixture", "retry", json!({"note": "restore it", "step": "develop"})),
                   opt("Re-scope", "explore", json!({"reason": "drop the fixture"})),
                   opt("Cancel", "cancel", json!({}))]})
    }

    #[test]
    fn the_card_says_who_acts_on_each_option() {
        let step =
            json!([{"host": "any", "run": "", "why": "label by hand", "expect": "labelled"}]);
        let retry = json!({"action": "retry", "note": "again"});
        let ticket = json!({"action": "file_task", "project": "mason", "title": "t", "body": "b"});
        let open = json!({"action": "open_session", "where": "task", "brief": "b"});
        let a = json!({"summary": "s", "options": [
            {"label": "You label the trails; then MASON retries", "recommended": true,
             "owner_steps": step, "actions": [retry.clone()]},
            {"label": "You look while MASON files the ticket", "recommended": false,
             "owner_steps": step, "actions": [ticket, open, retry.clone()]},
            {"label": "Run it again", "recommended": false, "action": "retry", "note": "n"}]});
        let c = build_card(1, 2, &a).unwrap();
        let who: Vec<&str> = (0..3)
            .map(|i| c["options"][i]["who"].as_str().unwrap())
            .collect();
        assert_eq!(who, ["owner", "both", "mason"]);
        let parsed = mason_adapter_api::card::Card::from_json(&c).unwrap();
        assert_eq!(parsed.options[1].who, mason_adapter_api::card::Who::Both);
    }

    #[test]
    fn every_prompt_says_hand_work_is_owner_work() {
        for text in [
            CAUSE_ASK.to_string(),
            crate::diagslow::prompt("k", "why", "facts"),
        ] {
            assert!(text.contains("work by hand counts as owner work"), "{text}");
            assert!(text.contains("starts its label with"), "{text}");
        }
    }

    #[test]
    fn the_recommended_option_decides_and_the_card_holds_every_options_action() {
        let (verdict, args) = recommended(&submission("explore"));
        assert_eq!(verdict, "explore");
        assert_eq!(args["reason"], "drop the fixture");
        let c = build_card(9, 4, &submission("retry")).unwrap();
        assert_eq!(c["key"], "diagnosis:9");
        assert_eq!(c["options"].as_array().unwrap().len(), 3);
        assert_eq!(c["options"][0]["recommended"], true);
        assert_eq!(c["options"][0]["action"]["note"], "restore it");
        assert_eq!(c["options"][2]["action"]["action"], "cancel");
        assert_eq!(c["evidence"][0], "error: no fixture");
        let parsed = mason_adapter_api::card::Card::from_json(&c).unwrap();
        assert_eq!(parsed.options.len(), 3);
        // An older submission has no card and is its own verdict.
        let old = json!({"verdict": "retry", "summary": "s", "note": "n"});
        assert!(build_card(1, 1, &old).is_none());
        assert_eq!(recommended(&old).0, "retry");
        let t = card_text(4, 9, "retry", &submission("retry"));
        assert!(
            t.contains("1. Retry with the fixture (recommended) / 2. Re-scope"),
            "{t}"
        );
    }

    #[test]
    fn a_recommended_cancel_or_explore_is_never_applied_by_itself() {
        for (rec, class) in [
            ("cancel", FailClass::Outside),
            ("cancel", FailClass::Code),
            ("explore", FailClass::Outside),
            ("explore", FailClass::Code),
        ] {
            let (verdict, _) = recommended(&submission(rec));
            let mut f = facts(true, class, &verdict);
            f.no_code_change = true;
            assert_eq!(decide(f), Action::Card, "{rec} {class:?}");
        }
        let (verdict, _) = recommended(&submission("retry"));
        assert_eq!(
            decide(facts(false, FailClass::Outside, &verdict)),
            Action::Apply
        );
    }

    #[test]
    fn the_card_says_what_is_suggested_with_the_recommendation_first() {
        let a = json!({"summary": "the test needs the fixture", "verdict": "ask",
                       "question": "Keep the old behaviour?", "recommendation": "Keep it",
                       "alternatives": ["Drop it"]});
        let t = card_text(7, 3, "ask", &a);
        assert!(
            t.starts_with("Task #7 failed on its own code. Diagnosis #3:"),
            "{t}"
        );
        assert!(
            t.contains("Keep the old behaviour?: Keep it (recommended) / Drop it"),
            "{t}"
        );
        let r = card_text(
            7,
            4,
            "retry",
            &json!({"summary": "s", "note": "use the fixture", "step": "develop"}),
        );
        assert!(
            r.contains("run it again from `develop` with this note: use the fixture"),
            "{r}"
        );
        let c = card_text(
            7,
            5,
            "close",
            &json!({"summary": "s", "kind": "duplicate", "duplicate_of": 4, "evidence": "same change"}),
        );
        assert!(c.contains("close it (duplicate of #4): same change"), "{c}");
    }

    #[test]
    fn the_prompt_lists_related_tasks_or_says_none() {
        let go = |rel: &[(u64, String)]| {
            prompt(
                1,
                "t",
                "b",
                None,
                "r",
                "",
                None,
                "",
                "",
                &["develop".into()],
                rel,
            )
        };
        assert!(go(&[]).contains("(none)\n\nIf one of them covers the cause"));
        let p = go(&[(2070, "Run test-gui on macos-26 [testing]".into())]);
        assert!(
            p.contains("- #2070: Run test-gui on macos-26 [testing]"),
            "{p}"
        );
        assert!(p.contains("`wait_for` on it"), "{p}");
    }

    #[test]
    fn needles_are_the_job_and_test_names_of_the_failure() {
        let n = needles(&["test-gui failed: the job (build_gui) crashed", "actool x"]);
        assert!(n.contains(&"test-gui".to_string()), "{n:?}");
        assert!(n.contains(&"build_gui".to_string()), "{n:?}");
        assert!(!n.contains(&"crashed".to_string()), "{n:?}");
        let tasks = vec![(
            5u64,
            "T".to_string(),
            "the test-gui job and actool".to_string(),
        )];
        let r = crate::diagcause::related(&tasks, &needles(&["test-gui is red"]), &[]);
        assert_eq!(r.len(), 1);
        assert!(crate::diagcause::related(&tasks, &needles(&["test-gui is red"]), &[5]).is_empty());
    }

    #[test]
    fn a_duplicate_refusal_names_its_task() {
        assert_eq!(
            duplicate_in("the ticket was refused: duplicate of #2070: \"x\""),
            Some(2070)
        );
        assert_eq!(duplicate_in("something else"), None);
    }

    #[test]
    fn the_prompt_carries_everything_the_agent_is_given() {
        let p = prompt(
            12,
            "Fix x",
            "the body",
            Some(&json!({"summary": "plan"})),
            "still red after 3 rounds",
            "## round 1\nfeedback one",
            Some("=== Earlier rounds tried ===\n- a dead end"),
            "--- t.log\nFAILED",
            " src/a.rs | 2 +-",
            &["explore".into(), "develop".into()],
            &[(7, "Fix test-gui [testing]".to_string())],
        );
        for want in [
            "Open or recently landed tasks that may cover this",
            "- #7: Fix test-gui [testing]",
            "Task #12",
            "the body",
            "\"summary\":\"plan\"",
            "still red after 3 rounds",
            "feedback one",
            "=== Earlier rounds tried ===\n- a dead end\n\n# The end of the last test logs",
            "FAILED",
            "src/a.rs",
            "explore, develop",
            "submit_diagnosis",
            "exactly one `recommended`",
            "Always give `cause`",
            "why the recommended option beats the others",
            "complete enough to carry out without further",
        ] {
            assert!(p.contains(want), "{want}");
        }
    }
}
