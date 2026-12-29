// SPDX-License-Identifier: GPL-3.0-or-later

//! Refine (#1749): a read-only, light-tier session that reads a proposed task from the tracker,
//! every note on it, the open tasks and issues, and the code, and says what the task needs
//! (`submit_brief`): `needs_owner` (nobody can act on it yet), `ready` (one task will do) or
//! `split` (clear, but several tasks). It never changes the task's state: the brief is a note of
//! kind `refine` plus `brief.json` in the task's folder, and an activity marker on the task
//! (`refining`, `needs_owner`, `refined`, `split_proposed`). A failed session has no effect but a
//! count; two in a row end in `needs_owner`, so a broken refine never leaves an issue stuck.
//!
//! A brief is trusted only after the owner approves it: approving a `ready` task writes the
//! brief as `plan.json` (the explore step's own shape) and the task skips exploring.
//!
//! When it runs on its own: once for every proposed task that came from the tracker, again
//! `refine_quiet_s` after the last edit, owner note or reporter reply, at most `refine_max`
//! times in all (the count is in the store, so a restart never resets it). The deadline is
//! checked on the tracker poll with the clock the poll passes in.

use crate::config::{RefineMode, TrackerCfg};
use crate::contract_token::ServeSession;
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::contract::{ContractHandle, NoChecks};
use mason_adapter_api::{SessionSpec, StepKind};
use mason_adapters::runner::{RunnerConfig, StepEnd, StepRunner};
use mason_core::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The current brief: `{at_ms, basis_ms, run, verdict, brief, approved}`.
pub const BRIEF_FILE: &str = "brief.json";
/// Every brief, oldest first, one JSON object per line.
const HISTORY_FILE: &str = "briefs.jsonl";
/// When the issue's title or body was last edited in the tracker, in ms.
const EDIT_FILE: &str = "refine-edit";
/// Sessions that failed in a row since the last brief.
const FAILS_FILE: &str = "refine-fails";

/// Refines in flight at once; the rest wait for the next tick.
const MAX_IN_FLIGHT: usize = 2;

static IN_FLIGHT: Mutex<Option<HashSet<(String, u64)>>> = Mutex::new(None);

fn flight_key(d: &Daemon, task: u64) -> (String, u64) {
    (d.cfg.data_dir.to_string_lossy().into_owned(), task)
}

fn in_flight(d: &Daemon, task: u64) -> bool {
    IN_FLIGHT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|s| s.contains(&flight_key(d, task)))
}

/// Take the place for `task`; false when it is taken or too many run.
fn enter(d: &Daemon, task: u64) -> bool {
    let mut g = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
    let set = g.get_or_insert_with(HashSet::new);
    let mine = d.cfg.data_dir.to_string_lossy().into_owned();
    if set.iter().filter(|(p, _)| *p == mine).count() >= MAX_IN_FLIGHT {
        return false;
    }
    set.insert(flight_key(d, task))
}

fn leave(d: &Daemon, task: u64) {
    if let Some(s) = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        s.remove(&flight_key(d, task));
    }
}

// ---- the stored brief -----------------------------------------------------------------------

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn write_json(path: &Path, v: &Value) -> bool {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, v.to_string()).is_ok() && std::fs::rename(&tmp, path).is_ok()
}

/// The current brief of the task whose folder is `dir`.
pub fn current(dir: &Path) -> Option<Value> {
    read_json(&dir.join(BRIEF_FILE))
}

/// Every brief the task has had, oldest first.
pub fn history(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join(HISTORY_FILE))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// The issue's title or body was edited in the tracker at `at_ms`.
pub fn note_edit(d: &Daemon, task: TaskId, at_ms: u64) {
    let dir = d.task_dir(task);
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(EDIT_FILE), at_ms.to_string());
}

/// When the inputs of a brief last changed: the issue's last edit, or the last owner note or
/// reporter reply. A brief made after it is current.
pub fn stamp(dir: &Path) -> u64 {
    let edit = std::fs::read_to_string(dir.join(EDIT_FILE))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let note = crate::ownernotes::list(dir)
        .iter()
        .filter(|n| matches!(n["kind"].as_str(), None | Some("owner" | "reporter")))
        .filter_map(|n| n["at_ms"].as_u64())
        .max()
        .unwrap_or(0);
    edit.max(note)
}

/// Whether the current brief was made before the inputs last changed.
pub fn stale(dir: &Path) -> bool {
    current(dir).is_some_and(|b| stamp(dir) > b["basis_ms"].as_u64().unwrap_or(0))
}

fn fails(dir: &Path) -> u32 {
    std::fs::read_to_string(dir.join(FAILS_FILE))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

fn set_fails(dir: &Path, n: u32) {
    if n == 0 {
        let _ = std::fs::remove_file(dir.join(FAILS_FILE));
    } else {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(dir.join(FAILS_FILE), n.to_string());
    }
}

fn list_of(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty())
        .collect()
}

/// The one line a brief is listed by.
pub fn summary_line(verdict: &str, brief: &Value) -> String {
    let first = |k: &str| {
        brief[k]
            .as_str()
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    match verdict {
        "needs_owner" => first("why"),
        "split" => format!(
            "{} ({} parts)",
            first("summary"),
            brief["parts"].as_array().map_or(0, Vec::len)
        ),
        _ => first("summary"),
    }
}

/// A brief as the text of its note.
pub fn note_text(verdict: &str, brief: &Value) -> String {
    let s = |k: &str| brief[k].as_str().unwrap_or("").trim().to_string();
    let bullets = |k: &str| {
        list_of(brief, k)
            .iter()
            .map(|q| format!("- {q}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    match verdict {
        "needs_owner" => {
            let mut t = format!("Refine: needs you. {}", s("why"));
            if let Some(n) = brief["duplicate_of"].as_u64() {
                t.push_str(&format!("\nLikely a duplicate of #{n}."));
            }
            if !list_of(brief, "questions_for_owner").is_empty() {
                t.push_str(&format!("\nQuestions for the owner:\n{}", bullets("questions_for_owner")));
            }
            if !list_of(brief, "questions_for_reporter").is_empty() {
                t.push_str(&format!(
                    "\nQuestions for the reporter:\n{}",
                    bullets("questions_for_reporter")
                ));
            }
            t
        }
        "split" => {
            let parts: Vec<String> = brief["parts"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(i, p)| {
                    format!(
                        "{}. {} (exit test: {})",
                        i + 1,
                        p["title"].as_str().unwrap_or("").trim(),
                        p["exit_test"].as_str().unwrap_or("").trim()
                    )
                })
                .collect();
            format!(
                "Refine: split into {} parts. {}\n{}",
                parts.len(),
                s("why_split"),
                parts.join("\n")
            )
        }
        _ => format!(
            "Refine: ready. {}\nProblem: {}\nCause: {}\nChange: {}\nTouches: {}\nExit test: {}\nSize: {}, risk: {}, priority: {}",
            s("summary"),
            s("problem"),
            s("cause"),
            s("change"),
            list_of(brief, "touches").join(", "),
            s("exit_test"),
            s("size"),
            s("risk"),
            s("priority"),
        ),
    }
}

/// The plan a `ready` brief becomes, in the explore step's own submission shape
/// (`submit_plan`): `summary`, `files`, `approach`, `acceptance_criteria`.
pub fn plan_of(brief: &Value) -> Value {
    let s = |k: &str| brief[k].as_str().unwrap_or("").trim().to_string();
    let exit = s("exit_test");
    json!({
        "summary": format!("{}\n\nProblem: {}", s("summary"), s("problem")).trim().to_string(),
        "files": list_of(brief, "touches"),
        "approach": format!("1. Cause: {}\n2. Change: {}", s("cause"), s("change")),
        "acceptance_criteria": [{
            "criterion": format!("The change the brief describes is done: {}", s("summary")),
            "check": exit,
        }],
    })
}

// ---- approving ------------------------------------------------------------------------------

/// What approving a proposed task should do about its brief.
#[derive(Debug, PartialEq, Eq)]
pub enum Approval {
    /// Approve as usual: explore runs.
    Plain,
    /// The current brief says `ready`: approve with explore skipped; the plan is written.
    Refined,
    /// The brief is out of date; it must be refined again first.
    Stale,
}

/// Decide how an approval without `--explore` goes.
pub fn approval(dir: &Path) -> Approval {
    let Some(b) = current(dir) else {
        return Approval::Plain;
    };
    if b["verdict"].as_str() != Some("ready") {
        return Approval::Plain;
    }
    if stale(dir) {
        Approval::Stale
    } else {
        Approval::Refined
    }
}

/// Write the current `ready` brief as the task's plan and mark it approved. The plan is
/// written before the approval event, so no step ever sees the task without it.
pub fn write_plan(dir: &Path) -> Result<(), String> {
    let mut b = current(dir).ok_or("the task has no brief")?;
    let plan = plan_of(&b["brief"]);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    if !write_json(&dir.join("plan.json"), &plan) {
        return Err("plan.json could not be written".into());
    }
    b["approved"] = json!(true);
    if !write_json(&dir.join(BRIEF_FILE), &b) {
        return Err("the brief could not be marked approved".into());
    }
    Ok(())
}

// ---- approving a split (#1750) -----------------------------------------------------------------

/// The owner's edits to a split brief's parts: `{brief_at_ms, parts}`. Used only while the
/// brief it was made from is the current one.
const SPLIT_EDIT_FILE: &str = "split-edit.json";

fn priority_of(name: &str) -> Option<Priority> {
    match name {
        "urgent" => Some(Priority::Urgent),
        "high" => Some(Priority::High),
        "normal" => Some(Priority::Normal),
        "low" => Some(Priority::Low),
        _ => None,
    }
}

/// Parts as the owner left them: parts marked `"drop": true` go, and the `after` indexes of
/// the rest are renumbered (a dependency on a dropped part is gone with it). Refuses no
/// parts, a part with no title, and an order with a cycle.
pub fn normalize_parts(parts: &[Value]) -> Result<Vec<Value>, String> {
    let mut map: Vec<Option<usize>> = vec![];
    let mut next = 0;
    for p in parts {
        if p["drop"].as_bool() == Some(true) {
            map.push(None);
        } else {
            map.push(Some(next));
            next += 1;
        }
    }
    let mut out = vec![];
    for p in parts.iter().filter(|p| p["drop"].as_bool() != Some(true)) {
        let mut q = p.clone();
        if let Some(o) = q.as_object_mut() {
            o.remove("drop");
        }
        let after: Vec<Value> = p["after"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .filter_map(|a| map.get(a as usize).copied().flatten())
            .map(|a| json!(a))
            .collect();
        q["after"] = json!(after);
        if q["title"].as_str().is_none_or(|t| t.trim().is_empty()) {
            return Err("every part needs a title".into());
        }
        out.push(q);
    }
    if out.is_empty() {
        return Err("a split needs at least one part".into());
    }
    if let Some(m) = mason_adapter_api::contract::brief_order_problem(&out) {
        return Err(m);
    }
    Ok(out)
}

/// The parts of the task's current split brief, with the owner's edits when they were made
/// from it; and whether they are edited.
pub fn split_parts(dir: &Path) -> Result<(Vec<Value>, bool), String> {
    let b = current(dir).ok_or("the task has no brief")?;
    if b["verdict"].as_str() != Some("split") {
        return Err("the current brief is not a split".into());
    }
    if let Some(e) = read_json(&dir.join(SPLIT_EDIT_FILE)) {
        if e["brief_at_ms"] == b["at_ms"] {
            if let Some(v) = e["parts"].as_array() {
                return Ok((v.clone(), true));
            }
        }
    }
    let parts = b["brief"]["parts"].as_array().cloned().unwrap_or_default();
    Ok((parts, false))
}

/// Keep the owner's edited parts (`mason task split --edit`). Returns the parts as kept.
pub fn save_split_edit(dir: &Path, parts: &[Value]) -> Result<Vec<Value>, String> {
    let b = current(dir).ok_or("the task has no brief")?;
    if b["verdict"].as_str() != Some("split") {
        return Err("the current brief is not a split".into());
    }
    let kept = normalize_parts(parts)?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    if !write_json(
        &dir.join(SPLIT_EDIT_FILE),
        &json!({"brief_at_ms": b["at_ms"], "parts": kept}),
    ) {
        return Err("the edit could not be written".into());
    }
    Ok(kept)
}

fn field(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").trim().to_string()
}

/// A part as a `ready` brief: the same fields, with the title as its summary.
fn part_brief(part: &Value) -> Value {
    let mut b = part.clone();
    if field(&b, "summary").is_empty() {
        b["summary"] = json!(field(part, "title"));
    }
    b
}

/// The text of a child task: its part (the owner approved it) and the issue it came from
/// (someone else's words when the issue is, which the child's trust fences).
fn child_body(part: &Value, i: usize, n: usize, issue: Option<(u64, &str, &str)>) -> String {
    let mut t = format!(
        "{}\n\nProblem: {}\nCause: {}\nChange: {}\nTouches: {}\nExit test: {}\n",
        field(part, "title"),
        field(part, "problem"),
        field(part, "cause"),
        field(part, "change"),
        list_of(part, "touches").join(", "),
        field(part, "exit_test"),
    );
    if let Some((number, title, body)) = issue {
        t.push_str(&format!(
            "\nThis is part {} of {} of issue #{number}. The original issue, as it was written:\n\n{title}\n\n{body}\n",
            i + 1,
            n
        ));
    }
    t
}

/// Write what a child of a split needs before it can run: its part as `plan.json` and as an
/// approved brief (so the develop prompt carries it as the owner's plan), and the parent's notes.
fn write_child(
    d: &Daemon,
    child: TaskId,
    parent: TaskId,
    part: &Value,
    now_ms: u64,
) -> Result<(), String> {
    let dir = d.task_dir(child);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let pb = part_brief(part);
    if !write_json(&dir.join("plan.json"), &plan_of(&pb)) {
        return Err(format!("plan.json of #{} could not be written", child.0));
    }
    let entry = json!({
        "at_ms": now_ms, "basis_ms": now_ms, "verdict": "ready", "brief": pb,
        "approved": true, "split_of": parent.0,
    });
    if !write_json(&dir.join(BRIEF_FILE), &entry) {
        return Err(format!("the brief of #{} could not be written", child.0));
    }
    if !crate::ownernotes::list(&dir).is_empty() {
        return Ok(());
    }
    for n in crate::ownernotes::list(&d.task_dir(parent)) {
        crate::ownernotes::append_with(
            &dir,
            n["at_ms"].as_u64().unwrap_or(now_ms),
            n["step"].as_str().unwrap_or(crate::ownernotes::NOTE_STEP),
            n["note"].as_str().unwrap_or(""),
            n["kind"].as_str().unwrap_or("owner"),
            n["by"].as_str().unwrap_or("owner"),
            json!({}),
        );
    }
    Ok(())
}

/// Approve the split the task's current brief proposes (with the owner's edits): one queued,
/// explored, approved task per part, the parent an umbrella that ends canceled. The children's
/// files are written before the event, at the ids they will get, so no step sees one without
/// its plan.
pub fn approve_split(d: &Arc<Daemon>, task: TaskId) -> Result<Vec<TaskId>, String> {
    let w = d.world().map_err(|e| e.to_string())?;
    let t = w
        .tasks
        .get(&task)
        .cloned()
        .ok_or_else(|| format!("no task #{}", task.0))?;
    if !matches!(t.state, State::Proposed | State::Deferred) {
        return Err(format!(
            "task #{} is {:?}; only a proposed or deferred task is split",
            task.0, t.state
        ));
    }
    let dir = d.task_dir(task);
    if stale(&dir) {
        spawn_manual(d, task, None);
        return Err(format!(
            "the brief on task #{} is out of date (the issue or its notes changed since); it is being refined again. Approve the split again when that is done",
            task.0
        ));
    }
    let (parts, _) = split_parts(&dir)?;
    let parts = normalize_parts(&parts)?;
    let p = d.project(t.project).ok_or("no such project")?;
    let row = d
        .store
        .tracker_items(&p.id)
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.task == task.0);
    let issue = row
        .as_ref()
        .map(|r| (r.number, r.title.as_str(), r.body.as_str()));
    let n = parts.len();
    let split: Vec<SplitPart> = parts
        .iter()
        .enumerate()
        .map(|(i, part)| SplitPart {
            title: field(part, "title"),
            body: child_body(part, i, n, issue),
            priority: priority_of(&field(part, "priority")).unwrap_or(t.priority),
            after: part["after"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| a.as_u64().map(|a| a as usize))
                .collect(),
        })
        .collect();
    let now = now_ms();
    // The ids are handed out in order, so the next one follows the highest.
    let first = w.tasks.keys().map(|t| t.0).max().map_or(1, |m| m + 1);
    for (i, part) in parts.iter().enumerate() {
        write_child(d, TaskId(first + i as u64), task, part, now)?;
    }
    let appended = d
        .emit(EventKind::TaskSplit {
            parent: task,
            parts: split,
        })
        .map_err(|e| e.to_string())?;
    let kids: Vec<TaskId> = appended
        .effects
        .iter()
        .filter_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .collect();
    // Another filing took an id in between: the files go where the children really are.
    for (i, k) in kids.iter().enumerate() {
        if k.0 != first + i as u64 {
            write_child(d, *k, task, &parts[i], now)?;
        }
    }
    if let Some(r) = &row {
        for k in &kids {
            let _ = d.store.add_tracker_item_task(&p.id, r.number, k.0);
        }
    }
    if let Some(mut b) = current(&dir) {
        b["approved"] = json!(true);
        b["split_into"] = json!(kids.iter().map(|k| k.0).collect::<Vec<_>>());
        write_json(&dir.join(BRIEF_FILE), &b);
    }
    crate::proposals::note_decision(d, task.0, true, "");
    d.tracker.refresh(t.project);
    d.poke();
    Ok(kids)
}

// ---- when to run ----------------------------------------------------------------------------

/// The tasks of project `pid` whose refine is due at `now_ms`, for `cfg`.
pub fn due(d: &Arc<Daemon>, pid: ProjectId, cfg: &TrackerCfg, now_ms: u64) -> Vec<u64> {
    if cfg.refine == RefineMode::Off {
        return vec![];
    }
    let Some(p) = d.project(pid) else {
        return vec![];
    };
    let Ok(w) = d.world() else { return vec![] };
    let mut out = vec![];
    for row in d.store.tracker_items(&p.id).unwrap_or_default() {
        let Some(t) = w.tasks.get(&TaskId(row.task)) else {
            continue;
        };
        if t.project != pid || t.state != State::Proposed || !row.open {
            continue;
        }
        if in_flight(d, row.task) {
            continue;
        }
        let dir = d.task_dir(t.id);
        let (auto_runs, _) = d.store.intake_refine(&p.id, row.number).unwrap_or((0, 0));
        let st = stamp(&dir);
        match current(&dir) {
            None => {
                if auto_runs >= cfg.refine_max {
                    cap_reached(d, t.id, pid, &p.id, row.number, st, now_ms);
                } else {
                    out.push(row.task);
                }
            }
            Some(b) => {
                let basis = b["basis_ms"].as_u64().unwrap_or(0);
                // Changed since the brief, and quiet for refine_quiet_s since the last change.
                if st > basis && now_ms >= st.saturating_add(cfg.refine_quiet_s * 1000) {
                    if auto_runs >= cfg.refine_max {
                        cap_reached(d, t.id, pid, &p.id, row.number, st, now_ms);
                    } else {
                        out.push(row.task);
                    }
                }
            }
        }
    }
    out
}

/// The cap on automatic runs is used up: the task says so, once, and waits for a manual refine.
fn cap_reached(
    d: &Arc<Daemon>,
    task: TaskId,
    pid: ProjectId,
    project: &str,
    number: u64,
    basis: u64,
    now_ms: u64,
) {
    let dir = d.task_dir(task);
    if current(&dir).is_some_and(|b| b["capped"].as_bool() == Some(true)) {
        return;
    }
    let brief = json!({
        "verdict": "needs_owner",
        "why": "automatic refines used up; run `mason task refine` to refine it again",
        "questions_for_owner": ["Decide on this issue yourself, or refine it again by hand."],
    });
    store_brief(
        d,
        task,
        pid,
        project,
        number,
        now_ms,
        basis,
        "needs_owner",
        brief,
        json!({"capped": true}),
    );
}

/// Look at the project's proposed tasks and start a refine for each one that is due. Called on
/// every tracker poll, with the poll's clock.
pub fn tick(d: &Arc<Daemon>, pid: ProjectId, cfg: &TrackerCfg, now_ms: u64) -> Vec<u64> {
    let tasks = due(d, pid, cfg, now_ms);
    let mut started = vec![];
    for t in tasks {
        if !enter(d, t) {
            continue;
        }
        started.push(t);
        let d2 = d.clone();
        std::thread::spawn(move || {
            let _ = run_inner(&d2, TaskId(t), true, now_ms, None);
            leave(&d2, t);
        });
    }
    started
}

/// Refine `task` now and wait for the result (the owner asked: `mason task refine`). Manual
/// runs are not counted against the cap. Returns the verdict.
pub fn run_manual(d: &Arc<Daemon>, task: TaskId, note: Option<&str>) -> Result<String, String> {
    if !enter(d, task.0) {
        return Err(format!("task #{} is being refined already", task.0));
    }
    let r = run_inner(d, task, false, now_ms(), note);
    leave(d, task.0);
    r
}

/// Start a manual refine in the background; false when one is running.
pub fn spawn_manual(d: &Arc<Daemon>, task: TaskId, note: Option<String>) -> bool {
    if !enter(d, task.0) {
        return false;
    }
    let d2 = d.clone();
    std::thread::spawn(move || {
        let _ = run_inner(&d2, task, false, now_ms(), note.as_deref());
        leave(&d2, task.0);
    });
    true
}

/// Run one refine whose place is already taken ([`enter`]). Tests use it through [`run_manual`]
/// and [`run_auto`].
pub fn run_auto(d: &Arc<Daemon>, task: TaskId, now_ms: u64) -> Result<String, String> {
    if !enter(d, task.0) {
        return Err(format!("task #{} is being refined already", task.0));
    }
    let r = run_inner(d, task, true, now_ms, None);
    leave(d, task.0);
    r
}

// ---- the run --------------------------------------------------------------------------------

fn mark(d: &Arc<Daemon>, task: TaskId, m: Option<RefineMark>) {
    let _ = d.emit(EventKind::RefineMarked {
        task,
        mark: m.map_or(String::new(), |m| m.name().to_string()),
    });
}

#[allow(clippy::too_many_arguments)]
fn store_brief(
    d: &Arc<Daemon>,
    task: TaskId,
    pid: ProjectId,
    project: &str,
    number: u64,
    now_ms: u64,
    basis: u64,
    verdict: &str,
    brief: Value,
    extra: Value,
) {
    let dir = d.task_dir(task);
    let _ = std::fs::create_dir_all(&dir);
    let mut entry = json!({
        "at_ms": now_ms, "basis_ms": basis, "verdict": verdict,
        "brief": brief, "approved": false,
    });
    if let Some(m) = extra.as_object() {
        for (k, v) in m {
            entry[k] = v.clone();
        }
    }
    write_json(&dir.join(BRIEF_FILE), &entry);
    {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(HISTORY_FILE))
        {
            let _ = writeln!(f, "{entry}");
        }
    }
    crate::ownernotes::append_with(
        &dir,
        now_ms,
        "refine",
        &note_text(verdict, &brief),
        "refine",
        "refine",
        json!({"verdict": verdict}),
    );
    let (m, key) = match verdict {
        "needs_owner" => (RefineMark::NeedsOwner, format!("refine-{}", task.0)),
        "split" => (RefineMark::SplitProposed, format!("refine-{}", task.0)),
        _ => (RefineMark::Refined, format!("refine-{}", task.0)),
    };
    mark(d, task, Some(m));
    if verdict == "needs_owner" {
        d.landing().raise(
            pid,
            &key,
            "tracker",
            &format!("needs you: {project} #{number}, refine could not act on it"),
        );
    } else {
        d.landing().clear(pid, &key);
    }
    d.poke();
}

fn run_inner(
    d: &Arc<Daemon>,
    task: TaskId,
    auto: bool,
    now_ms: u64,
    owner_note: Option<&str>,
) -> Result<String, String> {
    let w = d.world().map_err(|e| e.to_string())?;
    let t = w
        .tasks
        .get(&task)
        .cloned()
        .ok_or_else(|| format!("no task #{}", task.0))?;
    if !matches!(t.state, State::Proposed | State::Deferred) {
        return Err(format!(
            "task #{} is {:?}; only a proposed or deferred task is refined",
            task.0, t.state
        ));
    }
    let p = d.project(t.project).ok_or("no such project")?;
    let dir = d.task_dir(task);
    let row = d
        .store
        .tracker_items(&p.id)
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.task == task.0);
    let number = row.as_ref().map_or(0, |r| r.number);
    if let Some(n) = owner_note.map(str::trim).filter(|n| !n.is_empty()) {
        // The owner's words become a note; they are not part of the stored basis.
        crate::ownernotes::append_as(
            &dir,
            now_ms,
            crate::ownernotes::NOTE_STEP,
            n,
            "owner",
            "owner",
        );
    }
    if row.is_some() {
        let _ = d.store.note_intake_refine(&p.id, number, auto, now_ms);
    }
    let basis = stamp(&dir);
    mark(d, task, Some(RefineMark::Refining));
    d.poke();
    let result = session(d, &t, p, &dir, owner_note);
    match result {
        Ok(answer) => {
            let verdict = answer["verdict"]
                .as_str()
                .unwrap_or("needs_owner")
                .to_string();
            set_fails(&dir, 0);
            store_brief(
                d,
                task,
                t.project,
                &p.id,
                number,
                now_ms,
                basis,
                &verdict,
                answer,
                json!({}),
            );
            Ok(verdict)
        }
        Err(e) if defers(&e) => {
            // Nothing ran; the marker goes back to what the current brief says.
            let back = current(&dir).and_then(|b| match b["verdict"].as_str() {
                Some("needs_owner") => Some(RefineMark::NeedsOwner),
                Some("split") => Some(RefineMark::SplitProposed),
                Some("ready") => Some(RefineMark::Refined),
                _ => None,
            });
            mark(d, task, back);
            Err(e)
        }
        Err(e) => {
            let n = fails(&dir) + 1;
            set_fails(&dir, n);
            tracing::warn!(task = task.0, "refine failed ({n} in a row): {e}");
            if n >= 2 || !auto {
                set_fails(&dir, 0);
                let brief = json!({
                    "verdict": "needs_owner",
                    "why": format!("refine failed: {e}"),
                    "questions_for_owner": ["Look at this issue yourself, or run `mason task refine` again."],
                });
                store_brief(
                    d,
                    task,
                    t.project,
                    &p.id,
                    number,
                    now_ms,
                    basis,
                    "needs_owner",
                    brief,
                    json!({"failed": true}),
                );
                Err(format!("refine failed: {e}"))
            } else {
                // Cleared, so the next tick tries once more.
                mark(d, task, None);
                Err(format!("refine failed: {e}"))
            }
        }
    }
}

/// The notes of the task, one line each, with who wrote them.
fn notes_lines(dir: &Path) -> Vec<String> {
    crate::ownernotes::list(dir)
        .iter()
        .map(|n| {
            let kind = n["kind"].as_str().unwrap_or("owner");
            let who = match kind {
                "reporter" => "reporter (outside text)",
                "refine" => "an earlier refine (a model's brief, not the owner's)",
                _ => "owner",
            };
            let text = n["note"].as_str().unwrap_or("");
            let text: String = text.chars().take(2000).collect();
            format!("- [{who}] {}", text.replace('\n', "\n  "))
        })
        .collect()
}

fn session(
    d: &Arc<Daemon>,
    t: &Task,
    p: &crate::config::ProjectCfg,
    dir: &Path,
    owner_note: Option<&str>,
) -> Result<Value, String> {
    let w = d.world().map_err(|e| e.to_string())?;
    let rows = d.store.tracker_items(&p.id).unwrap_or_default();
    let open_tasks: Vec<(u64, String)> = w
        .tasks
        .values()
        .filter(|x| x.project == t.project && x.id != t.id && !x.state.is_terminal())
        .filter(|x| !matches!(x.state, State::Failed))
        .map(|x| (x.id.0, x.title.clone()))
        .collect();
    let open_issues: Vec<(u64, String)> = d
        .tracker
        .seen_items(t.project)
        .into_iter()
        .filter(|i| !i.is_pr && i.open)
        .map(|i| (i.number, i.title))
        .collect();
    let _ = rows;
    let notes = notes_lines(dir);
    let prompt = crate::prompts::refine_prompt(
        p,
        &crate::prompts::RefineInput {
            task: t.id.0,
            title: &t.title,
            body: &t.body,
            notes: &notes,
            open_tasks: &open_tasks,
            open_issues: &open_issues,
            owner_note,
        },
    );
    let wt = make_checkout(d, t.id, p);
    let out = run_session(d, t, p, &wt, &prompt);
    remove_checkout(d, t.id, p, &wt);
    out
}

fn checkout_dir(d: &Daemon, task: TaskId) -> std::path::PathBuf {
    d.cfg.data_dir.join("refine").join(format!("t{}", task.0))
}

/// A scratch worktree of the base branch; the project's own directory when one cannot be made
/// (the session reads only).
fn make_checkout(d: &Daemon, task: TaskId, p: &crate::config::ProjectCfg) -> std::path::PathBuf {
    let dir = checkout_dir(d, task);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(dir.parent().unwrap_or(&dir));
    let ok = mason_landing::git::ok(
        &p.path,
        &[
            "worktree",
            "add",
            "--detach",
            &dir.to_string_lossy(),
            &p.base_ref(),
        ],
    );
    if ok {
        dir
    } else {
        p.path.clone()
    }
}

fn remove_checkout(d: &Daemon, task: TaskId, p: &crate::config::ProjectCfg, wt: &Path) {
    if wt == p.path {
        return;
    }
    let dir = checkout_dir(d, task);
    let _ = mason_landing::git::run(
        &p.path,
        &["worktree", "remove", "--force", &dir.to_string_lossy()],
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// What a refine session's error starts with when it did not run for want of the account: it
/// is a deferral, never a failure (task 2930).
const DEFERRED: &str = "deferred: ";

/// An error that is a deferral, not a failure: nothing ran, so it is not counted toward the
/// two in a row that file a needs_owner brief.
fn defers(e: &str) -> bool {
    e == "no slot" || e.starts_with(DEFERRED)
}

fn run_session(
    d: &Arc<Daemon>,
    t: &Task,
    p: &crate::config::ProjectCfg,
    wt: &Path,
    prompt: &str,
) -> Result<Value, String> {
    // The task's budget (task 2416): at a limit no refine session starts; the task stays as it is.
    if let Some(h) = crate::task_budget::over(d, t.id) {
        return Err(format!(
            "the task's budget is reached ({}: {} of {}), so no refine session started",
            h.0, h.1, h.2
        ));
    }
    crate::sidepick::run(d, p, true, t.id.0, |p, again| {
        let mut refused = None;
        let said = refine_on(d, t, p, wt, prompt, again, &mut refused);
        (said, refused)
    })
}

/// One refine session on `p`'s account; `refused` says why the provider would not run it.
fn refine_on(
    d: &Arc<Daemon>,
    t: &Task,
    p: &crate::config::ProjectCfg,
    wt: &Path,
    prompt: &str,
    again: &str,
    refused: &mut Option<mason_adapters::runner::HoldReason>,
) -> Result<Value, String> {
    // The one gate for side sessions (task 2930): a held or paused account defers the refine.
    let sess =
        crate::holds::side_session(d, &p.account, Some(t.id.0), crate::holds::SideKind::Refine)
            .map_err(|why| format!("{DEFERRED}{why}"))?;
    let (agent, eff) = crate::jobs::session_agent_for(d, p);
    let mapped = crate::tier_uses::entry(&eff, "refine");
    // The CLI does not read the worktree's instruction file here; the base commit's copy comes
    // in the prompt (decision 2313).
    let skills_copy = std::env::temp_dir().join(format!("mason-refine-skills-{}", t.id.0));
    let prompt = match crate::jobs::foreign_block(p, agent.provider, StepKind::Refine, &skills_copy)
    {
        Some(b) => format!("{prompt}\n\n{b}"),
        None => prompt.to_string(),
    };
    let prompt = prompt.as_str();
    let contract = ContractHandle::new(StepKind::Refine, Box::new(NoChecks));
    let key = format!("refine{}x{}{again}", t.id.0, now_ms());
    contract
        .serve_session(d, &d.cfg.sockets_dir().join(format!("{key}.sock")))
        .map_err(|e| format!("the contract socket could not be made: {e}"))?;
    let mut spec = SessionSpec::new(StepKind::Refine, prompt, wt);
    spec.model = crate::sidepick::account_model(d, &p.account)
        .or(mapped.model)
        .or_else(|| agent.ladder.first().cloned());
    spec.effort = mapped.effort;
    crate::tier_uses::record(
        d,
        "refine",
        t.id.0,
        agent.provider.name(),
        &spec.model,
        &spec.effort,
    );
    spec.env = p.agent_env.clone();
    spec.env.retain(|(k, _)| k != "MASON_TASK");
    spec.tool_timeout = Duration::from_secs(120);
    spec.deadline = Some(Duration::from_secs(900));
    spec.run_key = Some(key.clone());
    spec.on_tokens = sess.sink(d);
    let model = spec.model.clone();
    let started = std::time::Instant::now();
    // The lowest rank among LLM work, behind every pipeline step: a debt's band. It counts
    // against the same `llm:*` limit as an agent step.
    let needs = crate::sched::needs_of(&BTreeMap::new(), Some(&p.account));
    let rank = mason_scheduler::Rank::new(false, 0, 3, now_ms(), t.id.0, false).debt();
    let slot = match d.broker.acquire(
        t.id,
        &format!("#{} refine", t.id.0),
        rank,
        needs,
        &crate::fallback::slot_alive(d, t.id),
        &mut |_why| {},
    ) {
        Ok(s) => s,
        Err(_) => {
            contract.shutdown();
            return Err("no slot".into());
        }
    };
    let adapter = crate::jobs::adapter_for(d, p, wt);
    let runner = StepRunner::new(adapter.as_ref(), RunnerConfig::default());
    let report = runner.run(spec, &contract);
    drop(slot);
    contract.shutdown();
    if let Some(u) = &report.usage {
        crate::usage::record_snapshot(d, &p.account, u);
    }
    // The session counts toward the task's budget (task 2416), and a limit holds the account.
    *refused = report.hold().cloned();
    sess.record(
        d,
        &p.id,
        &key,
        model.as_deref(),
        started.elapsed().as_millis() as u64,
        &report.tokens,
    );
    if let StepEnd::Hold(_) = &report.end {
        return Err(format!("{DEFERRED}the provider is holding the account"));
    }
    if let Some(said) = crate::agentbin::could_not_start(&report.end) {
        crate::agentbin::launch_failed(d, t.project, said);
    }
    match report.end {
        StepEnd::Accepted { submission, .. } => Ok(submission),
        StepEnd::Failed(why) => Err(format!("the session failed: {why:?}")),
        _ => Err("the session ended without a brief".into()),
    }
}

/// The marker, the current brief's verdict and when it was made, for a task's view.
pub fn view(d: &Daemon, t: &Task) -> Value {
    let dir = d.task_dir(t.id);
    let b = current(&dir);
    json!({
        "marker": t.refine.map(RefineMark::name),
        "verdict": b.as_ref().and_then(|b| b["verdict"].as_str()),
        "summary": b.as_ref().map(|b| summary_line(b["verdict"].as_str().unwrap_or(""), &b["brief"])),
        "brief": b.as_ref().map(|b| b["brief"].clone()),
        "at_ms": b.as_ref().and_then(|b| b["at_ms"].as_u64()),
        "stale": stale(&dir),
        "approved": b.as_ref().and_then(|b| b["approved"].as_bool()).unwrap_or(false),
        "history": history(&dir).len(),
    })
}

/// What the Intake page shows about a task imported from issue `number` of project `pid`
/// (#1752). `None` unless the task is proposed or deferred.
pub fn row(d: &Daemon, t: &Task, pid: &str, number: u64) -> Option<mason_protocol::IntakeRefine> {
    if !matches!(t.state, State::Proposed | State::Deferred) {
        return None;
    }
    let dir = d.task_dir(t.id);
    let b = current(&dir);
    let verdict = b.as_ref().and_then(|b| b["verdict"].as_str()).unwrap_or("");
    let brief = b.as_ref().map_or(Value::Null, |b| b["brief"].clone());
    let max = d
        .projects()
        .values()
        .find(|p| p.id == pid)
        .and_then(|p| p.services.tracker.as_ref().map(|c| c.refine_max))
        .unwrap_or(0);
    let used = d.store.intake_refine(pid, number).map_or(0, |(n, _)| n);
    let part = |p: &Value| mason_protocol::IntakeSplitPart {
        title: p["title"].as_str().unwrap_or("").to_string(),
        body: p["body"].as_str().unwrap_or("").to_string(),
        priority: p["priority"].as_str().unwrap_or("").to_string(),
        exit_test: p["exit_test"].as_str().unwrap_or("").to_string(),
        after: p["after"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a.as_u64().map(|a| a as u32))
            .collect(),
    };
    let parts = if verdict == "split" {
        split_parts(&dir).map(|(p, _)| p).unwrap_or_default()
    } else {
        vec![]
    };
    Some(mason_protocol::IntakeRefine {
        marker: t.refine.map(RefineMark::name).unwrap_or("").to_string(),
        verdict: verdict.to_string(),
        summary: if b.is_some() {
            summary_line(verdict, &brief)
        } else {
            String::new()
        },
        why: brief["why"].as_str().unwrap_or("").trim().to_string(),
        questions_for_owner: list_of(&brief, "questions_for_owner"),
        questions_for_reporter: list_of(&brief, "questions_for_reporter"),
        stale: stale(&dir),
        retries_left: max.saturating_sub(used),
        parts: parts.iter().map(part).collect(),
        earlier_briefs: history(&dir).len().saturating_sub(usize::from(b.is_some())) as u32,
        brief_ms: b.as_ref().and_then(|b| b["at_ms"].as_u64()).unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_usage_limit_in_refine_is_a_deferral_not_a_failure() {
        assert!(defers(&format!(
            "{DEFERRED}the provider is holding the account"
        )));
        assert!(defers("no slot"));
        assert!(!defers("the session failed: Crash"));
    }

    fn ready() -> Value {
        json!({"summary": "s", "problem": "p", "cause": "a.rs:1", "change": "c",
            "touches": ["a.rs", "b.rs"], "exit_test": "cargo test x"})
    }

    #[test]
    fn a_ready_brief_becomes_a_plan_in_the_explore_shape() {
        let plan = plan_of(&ready());
        assert!(mason_adapter_api::contract::validate("submit_plan", &plan).is_ok());
        assert_eq!(plan["files"], json!(["a.rs", "b.rs"]));
        assert_eq!(plan["acceptance_criteria"][0]["check"], "cargo test x");
    }

    #[test]
    fn staleness_follows_the_last_change_after_the_brief() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(approval(d.path()), Approval::Plain);
        std::fs::write(d.path().join(EDIT_FILE), "100").unwrap();
        write_json(
            &d.path().join(BRIEF_FILE),
            &json!({"verdict": "ready", "basis_ms": 100, "brief": ready()}),
        );
        assert_eq!(approval(d.path()), Approval::Refined);
        crate::ownernotes::append_as(d.path(), 200, "note", "look at b.rs", "owner", "me");
        assert_eq!(approval(d.path()), Approval::Stale);
        // A refine's own note and a failed count are not changes.
        std::fs::write(d.path().join(EDIT_FILE), "50").unwrap();
        crate::ownernotes::clear(d.path());
        crate::ownernotes::append_as(d.path(), 900, "refine", "brief", "refine", "refine");
        assert_eq!(approval(d.path()), Approval::Refined);
        write_plan(d.path()).unwrap();
        assert!(d.path().join("plan.json").exists());
        assert!(current(d.path()).unwrap()["approved"].as_bool().unwrap());
    }

    #[test]
    fn a_split_and_a_needs_owner_brief_approve_plainly() {
        let d = tempfile::tempdir().unwrap();
        for v in ["split", "needs_owner"] {
            write_json(
                &d.path().join(BRIEF_FILE),
                &json!({"verdict": v, "basis_ms": 0, "brief": {}}),
            );
            assert_eq!(approval(d.path()), Approval::Plain);
        }
    }
}
