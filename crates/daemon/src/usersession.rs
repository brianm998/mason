// SPDX-License-Identifier: GPL-3.0-or-later

//! Owner sessions (s364, decision 0357): the owner's conversation with an agent, held by the
//! daemon and not by a terminal.
//!
//! A session has an id, an optional task (a later stage adds sessions about no task), a kind
//! (`task` now), who opened it and when, its last activity, its turn count and a state: `open`,
//! `working` while a turn is in flight, or `ended`. Its messages are stored in order in one model
//! for every provider (task 1620, docs/stages/s1617.md): a `kind` (`owner`, `agent`, `tool`,
//! `edit`, `plan`, `status`, `notice`) and a JSON `meta`, with the older `role` kept.
//!
//! Each owner message is one adapter turn, through [`AgentAdapter`] and never a provider's
//! binary by name: `resume` of the task agent's latest session when there is one (the same
//! lookup `mason task open` uses), else `start`, in the task's worktree. The session lives in the
//! store, so it survives the dialog closing, the client going away and a daemon restart (a turn in
//! flight at a restart is marked interrupted in the transcript). It ends when the owner ends it,
//! or after `[sessions] idle_end_h` hours (default 24; 0: never) with no message.
//!
//! The rule against the pipeline: while a session is `working`, the task's next agent step does
//! not launch and its wait reads [`HOLD_REASON`]; an open session that is idle holds nothing.
//! Opening while the task's step is running asks first (`step_running`, then `confirm`).

use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::{AgentCaps, AgentEvent, Outcome, PlanItem, SessionSpec, StepKind};
use mason_core::*;
use mason_store::owner_sessions::{OwnerMessageRow, OwnerSessionRow};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// The session kind of a conversation about a task.
pub const KIND_TASK: &str = "task";

/// Why a task's next agent step waits while a session is replying.
pub const HOLD_REASON: &str = "owner session replying";

/// A turn is cut off after this long.
const TURN_DEADLINE: Duration = Duration::from_secs(1800);

/// At start: a turn that was in flight did not survive, so say so in its transcript; and end the
/// sessions nobody has written to for too long, from now on.
pub fn on_start(d: &Arc<Daemon>) {
    let _ = d.store.interrupt_owner_sessions(now_ms());
    crate::bg::spawn_loop(d, "owner-sessions", move |weak| {
        std::thread::sleep(Duration::from_secs(60));
        let Some(d) = weak.upgrade() else {
            return false;
        };
        end_idle(&d, now_ms());
        true
    });
}

/// End every idle session with no message for `idle_end_h` hours. Returns the ids.
pub fn end_idle(d: &Arc<Daemon>, now: u64) -> Vec<u64> {
    let hours = d.cfg.idle_end_h;
    if hours == 0 {
        return vec![];
    }
    let limit = hours.saturating_mul(3_600_000);
    let mut ended = vec![];
    for s in d.store.open_owner_sessions().unwrap_or_default() {
        if s.state == "open" && now.saturating_sub(s.last_ms) >= limit {
            let _ = d.store.add_owner_message(
                s.id,
                "tool",
                &format!("the session ended: no message for {hours} h"),
                now,
            );
            let _ = d.store.set_owner_session_state(s.id, "ended", now);
            ended.push(s.id);
        }
    }
    if !ended.is_empty() {
        d.poke();
    }
    ended
}

/// Is an owner session replying about this task? Then its next agent step waits.
pub fn replying(d: &Daemon, task: TaskId) -> bool {
    d.store
        .open_owner_sessions()
        .unwrap_or_default()
        .iter()
        .any(|s| s.task == Some(task.0) && s.state == "working")
}

/// The first message, drafted from the task. Pure over its inputs.
#[allow(clippy::too_many_arguments)]
pub fn draft_prompt(
    number: u64,
    title: &str,
    body: &str,
    state: &str,
    reason: &str,
    history: &str,
    plan: Option<&Value>,
    logs: &str,
) -> String {
    let none = |s: &str, empty: &str| {
        if s.trim().is_empty() {
            empty.to_string()
        } else {
            s.trim().to_string()
        }
    };
    format!(
        "I want to talk about task #{number}, \"{title}\". You are in its worktree.\n\n\
         # The task\n{body}\n\n\
         # Where it stands\nState: {state}.\n\n\
         # The last failure\n{reason}\n\n\
         # What each round was told\n{history}\n\n\
         # The plan\n{plan}\n\n\
         # The end of the last test logs\n{logs}\n\n\
         # What I expect\nLook at the worktree and tell me what you find and what you would do \
         next. Change nothing until I say so.\n",
        body = none(body, "(no description)"),
        reason = none(reason, "(none: it has not failed)"),
        history = none(history, "(nothing was recorded)"),
        plan = plan.map_or("(none)".to_string(), |p| p.to_string()),
        logs = none(logs, "(no logs)"),
    )
}

/// The draft for a task, from what the daemon knows of it.
pub fn draft(d: &Arc<Daemon>, task: TaskId) -> Result<String, String> {
    let w = d.world().map_err(|e| e.to_string())?;
    let t = w.tasks.get(&task).ok_or("no such task")?;
    let dir = d.cfg.task_dir(task.0);
    let plan: Option<Value> = std::fs::read_to_string(dir.join("plan.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let history = std::fs::read_to_string(dir.join("feedback-history.txt")).unwrap_or_default();
    let first = draft_prompt(
        task.0,
        &t.title,
        &t.body,
        mason_store::state_name(t.state),
        t.failure.as_deref().unwrap_or(""),
        &history,
        plan.as_ref(),
        &crate::diagnose::log_tails(&dir, 2, 30),
    );
    // A task the recovery agent handed off brings its brief, fenced as data (task 1111).
    Ok(match d.store.recovery_brief(task.0).ok().flatten() {
        Some((brief, _)) => format!(
            "{first}\n# The recovery brief\n{}\n",
            crate::recovery::fenced_brief(&brief)
        ),
        None => first,
    })
}

/// The open session of a task, if there is one.
pub fn open_of(d: &Daemon, task: TaskId) -> Option<OwnerSessionRow> {
    d.store
        .open_owner_sessions()
        .unwrap_or_default()
        .into_iter()
        .find(|s| s.task == Some(task.0) && s.kind == KIND_TASK)
}

/// What opening a session answers.
pub struct Opened {
    pub session: OwnerSessionRow,
    /// The drafted first message, while the session has no message of the owner's yet.
    pub draft: Option<String>,
    pub created: bool,
}

/// Open the owner's session about a task, or return the one that is open. With the task's step
/// running, ask first: `Err` with `step_running` unless `confirm`.
pub fn open_for_task(
    d: &Arc<Daemon>,
    task: TaskId,
    who: &str,
    confirm: bool,
) -> Result<Opened, OpenError> {
    let w = d.world().map_err(|e| OpenError::Other(e.to_string()))?;
    let t = w
        .tasks
        .get(&task)
        .ok_or_else(|| OpenError::Other("no such task".into()))?;
    let account = d.account_of(t.project).to_string();
    let (session, created) = match open_of(d, task) {
        Some(s) => (s, false),
        None => {
            if !confirm && w.open_run(task).is_some_and(|r| d.has_job(r)) {
                return Err(OpenError::StepRunning);
            }
            let id = d
                .store
                .add_owner_session(Some(task.0), KIND_TASK, &account, who, now_ms())
                .map_err(|e| OpenError::Other(e.to_string()))?;
            crate::attention::intervene(d, "open_session", Some(task), who, "", "");
            d.poke();
            let s = d
                .store
                .owner_session(id)
                .ok()
                .flatten()
                .ok_or_else(|| OpenError::Other("the session was not stored".into()))?;
            (s, true)
        }
    };
    let owner_spoke = d
        .store
        .owner_messages(session.id, 0)
        .unwrap_or_default()
        .iter()
        .any(|m| m.role == "owner");
    let draft = if owner_spoke {
        None
    } else {
        Some(draft(d, task).map_err(OpenError::Other)?)
    };
    Ok(Opened {
        session,
        draft,
        created,
    })
}

pub enum OpenError {
    /// The task's step is running; send again with `confirm`.
    StepRunning,
    Other(String),
}

/// The owner's message: stored at once, answered by a turn on its own thread. `Err` if the
/// session is gone, ended or already replying.
pub fn post(d: &Arc<Daemon>, id: u64, text: &str, who: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("the message is empty".into());
    }
    let s = d
        .store
        .owner_session(id)
        .map_err(|e| e.to_string())?
        .ok_or("no such session")?;
    match s.state.as_str() {
        "ended" => return Err("the session has ended".into()),
        "working" => return Err("the agent is still replying".into()),
        _ => {}
    }
    let now = now_ms();
    let mid = d
        .store
        .add_owner_message_kind(id, "owner", "owner", text, "", now)
        .map_err(|e| e.to_string())?;
    d.store
        .set_owner_session_state(id, "working", now)
        .map_err(|e| e.to_string())?;
    let _ = who;
    let first = row(mid, "owner", "owner", text, &json!({}), now);
    push(d, id, mid.saturating_sub(1), vec![first], true);
    d.poke();
    let d2 = d.clone();
    let text = text.to_string();
    std::thread::Builder::new()
        .name(format!("owner-turn-{id}"))
        .spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                turn(&d2, id, &text, mid)
            }));
            let sid = r.as_ref().ok().cloned().flatten();
            if r.is_err() {
                notice(&d2, id, "the turn failed inside the daemon", "failed", mid);
            }
            d2.owner_turns
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            d2.owner_stops
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            d2.owner_partial
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            let _ = d2.store.finish_owner_turn(id, sid.as_deref(), now_ms());
            let newest = d2
                .store
                .owner_messages(id, mid)
                .ok()
                .and_then(|m| m.last().map(|m| m.id))
                .unwrap_or(mid);
            push(&d2, id, newest, vec![], false);
            d2.poke();
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// The most characters of a tool call's input a `tool` row keeps.
pub const TOOL_INPUT_MAX: usize = 1000;

/// The least wall time between two pushes that carry only new partial text.
pub const PARTIAL_GAP_MS: u64 = 100;

/// A change of an owner session, as the sockets get it.
#[derive(Clone, Debug)]
pub struct SessionPush {
    pub session: u64,
    /// The newest message id before the first of `rows`.
    pub after: u64,
    /// Messages stored or changed (a client replaces by id).
    pub rows: Vec<OwnerMessageRow>,
    pub partial: String,
    pub working: bool,
}

fn row(id: u64, role: &str, kind: &str, text: &str, meta: &Value, at: u64) -> OwnerMessageRow {
    OwnerMessageRow {
        id,
        session: 0,
        role: role.into(),
        text: text.into(),
        at_ms: at,
        kind: kind.into(),
        meta: if meta.as_object().is_some_and(|o| o.is_empty()) {
            String::new()
        } else {
            meta.to_string()
        },
    }
}

/// Send a change to the sockets that follow this session.
fn push(d: &Daemon, session: u64, after: u64, rows: Vec<OwnerMessageRow>, working: bool) {
    let partial = d
        .owner_partial
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&session)
        .cloned()
        .unwrap_or_default();
    let _ = d.session_bus.send(Arc::new(SessionPush {
        session,
        after,
        rows,
        partial,
        working,
    }));
}

/// Store a notice row and push it.
fn notice(d: &Daemon, id: u64, text: &str, what: &str, after: u64) {
    let meta = json!({"what": what});
    let at = now_ms();
    if let Ok(mid) =
        d.store
            .add_owner_message_kind(id, "tool", "notice", text, &meta.to_string(), at)
    {
        push(
            d,
            id,
            after,
            vec![row(mid, "tool", "notice", text, &meta, at)],
            true,
        );
    }
    d.poke();
}

/// Rate limit for pushes that carry only new partial text: at most one per `gap` ms of the
/// clock it is given. Pure, so a test drives it with a clock of its own.
#[derive(Debug)]
pub struct Throttle {
    gap: u64,
    last: Option<u64>,
}

impl Throttle {
    pub fn new(gap: u64) -> Throttle {
        Throttle { gap, last: None }
    }

    /// May a push go at `now`? A yes counts as the push.
    pub fn allow(&mut self, now: u64) -> bool {
        if self.last.is_none_or(|l| now.saturating_sub(l) >= self.gap) {
            self.last = Some(now);
            true
        } else {
            false
        }
    }

    /// A push of another kind went at `now`: partial pushes wait from here.
    pub fn sent(&mut self, now: u64) {
        self.last = Some(now);
    }
}

/// What one event changed.
#[derive(Debug, Default)]
pub struct Change {
    /// Messages stored or changed.
    pub rows: Vec<OwnerMessageRow>,
    /// The partial text moved (or was cleared).
    pub partial: bool,
}

/// One turn's events as stored messages. Holds only what a turn needs between events.
pub struct Rec {
    session: u64,
    /// The text so far of the agent's message in progress; cleared when its `Text` arrives.
    pub partial: String,
    plan: Option<u64>,
    status: Option<(u64, serde_json::Map<String, Value>)>,
    /// The newest message id the recorder knows.
    pub newest: u64,
}

impl Rec {
    pub fn new(session: u64, newest: u64) -> Rec {
        Rec {
            session,
            partial: String::new(),
            plan: None,
            status: None,
            newest,
        }
    }

    fn add(
        &mut self,
        store: &mason_store::Store,
        role: &str,
        kind: &str,
        text: &str,
        meta: Value,
        now: u64,
    ) -> Option<OwnerMessageRow> {
        let mid = store
            .add_owner_message_kind(
                self.session,
                role,
                kind,
                text,
                &if meta.as_object().is_some_and(|o| o.is_empty()) {
                    String::new()
                } else {
                    meta.to_string()
                },
                now,
            )
            .ok()?;
        self.newest = self.newest.max(mid);
        Some(row(mid, role, kind, text, &meta, now))
    }

    /// The status row of the turn: made at the first figure, updated after.
    fn status(
        &mut self,
        store: &mason_store::Store,
        key: &str,
        v: Value,
        now: u64,
    ) -> Option<OwnerMessageRow> {
        let (mut mid, mut meta) = match self.status.take() {
            Some(s) => (Some(s.0), s.1),
            None => (None, Default::default()),
        };
        meta.insert(key.into(), v);
        let meta_v = Value::Object(meta.clone());
        let text = status_line(&meta_v);
        let r = match mid.take() {
            Some(id) => {
                store
                    .update_owner_message(id, &text, &meta_v.to_string())
                    .ok()?;
                row(id, "tool", "status", &text, &meta_v, now)
            }
            None => self.add(store, "tool", "status", &text, meta_v, now)?,
        };
        self.status = Some((r.id, meta));
        Some(r)
    }

    /// Take one adapter event. `Finished` is not handled here.
    pub fn event(&mut self, store: &mason_store::Store, ev: AgentEvent, now: u64) -> Change {
        let mut c = Change::default();
        match ev {
            AgentEvent::TextDelta(t) => {
                self.partial.push_str(&t);
                c.partial = true;
            }
            AgentEvent::Text(t) => {
                c.partial = !self.partial.is_empty();
                self.partial.clear();
                if !t.trim().is_empty() {
                    c.rows
                        .extend(self.add(store, "agent", "agent", &t, json!({}), now));
                }
            }
            AgentEvent::ToolCall { name, summary } => {
                let input: String = summary.chars().take(TOOL_INPUT_MAX).collect();
                c.rows.extend(self.add(
                    store,
                    "tool",
                    "tool",
                    &tool_line(&name, &summary),
                    json!({"name": name, "input": input}),
                    now,
                ));
            }
            AgentEvent::FileEdit {
                tool,
                path,
                old,
                new,
                truncated,
                ..
            } => {
                c.rows.extend(self.add(
                    store,
                    "tool",
                    "edit",
                    &format!("{tool}: {path}"),
                    json!({"path": path, "tool": tool, "old": old, "new": new,
                           "truncated": truncated}),
                    now,
                ));
            }
            AgentEvent::Plan { items } => {
                let meta = plan_meta(&items);
                let text = format!(
                    "plan: {} of {} done",
                    items
                        .iter()
                        .filter(|i| i.status == mason_adapter_api::PlanStatus::Done)
                        .count(),
                    items.len()
                );
                match self.plan {
                    Some(id) => {
                        if store
                            .update_owner_message(id, &text, &meta.to_string())
                            .is_ok()
                        {
                            c.rows.push(row(id, "tool", "plan", &text, &meta, now));
                        }
                    }
                    None => {
                        if let Some(r) = self.add(store, "tool", "plan", &text, meta, now) {
                            self.plan = Some(r.id);
                            c.rows.push(r);
                        }
                    }
                }
            }
            AgentEvent::Tokens(t) => {
                c.rows.extend(self.status(
                    store,
                    "tokens",
                    json!({"input": t.input, "output": t.output, "cache_read": t.cache_read,
                           "cache_create": t.cache_create, "cost_usd": t.cost_usd}),
                    now,
                ));
            }
            AgentEvent::Model(m) => c.rows.extend(self.status(store, "model", json!(m), now)),
            AgentEvent::Context { used, window } => {
                c.rows.extend(self.status(
                    store,
                    "context",
                    json!({"used": used, "window": window}),
                    now,
                ));
            }
            AgentEvent::ApiRetry {
                attempt,
                status,
                delay_ms,
            } => {
                c.rows.extend(self.add(
                    store,
                    "tool",
                    "notice",
                    &format!("the provider asked to retry (attempt {attempt})"),
                    json!({"what": "retry", "attempt": attempt, "status": status,
                           "delay_ms": delay_ms}),
                    now,
                ));
            }
            _ => {}
        }
        c
    }

    /// A notice row, e.g. that the turn ended, was interrupted or was stopped.
    pub fn notice(
        &mut self,
        store: &mason_store::Store,
        text: &str,
        what: &str,
        now: u64,
    ) -> Option<OwnerMessageRow> {
        self.add(store, "tool", "notice", text, json!({"what": what}), now)
    }
}

fn plan_meta(items: &[PlanItem]) -> Value {
    json!({"items": items.iter()
        .map(|i| json!({"text": i.text, "status": i.status.as_str()}))
        .collect::<Vec<_>>()})
}

/// The status row's one line, for clients that draw only the text.
fn status_line(meta: &Value) -> String {
    let mut parts = vec![];
    if let Some(m) = meta["model"].as_str() {
        parts.push(m.to_string());
    }
    let t = &meta["tokens"];
    if t.is_object() {
        let n = t["input"].as_u64().unwrap_or(0) + t["output"].as_u64().unwrap_or(0);
        parts.push(format!("{n} tokens"));
    }
    let c = &meta["context"];
    if let (Some(u), Some(w)) = (c["used"].as_u64(), c["window"].as_u64().filter(|w| *w > 0)) {
        parts.push(format!("context {}%", u * 100 / w));
    }
    if parts.is_empty() {
        "status".into()
    } else {
        parts.join(" · ")
    }
}

/// One turn: the adapter's events become stored messages, in order.
fn turn(d: &Arc<Daemon>, id: u64, text: &str, newest: u64) -> Option<String> {
    let mut rec = Rec::new(id, newest);
    let say = |t: &str| notice(d, id, t, "failed", newest);
    let Ok(Some(s)) = d.store.owner_session(id) else {
        return None;
    };
    let task = s.task.map(TaskId);
    let found = match task {
        Some(task) => d.world().ok().and_then(|w| {
            let t = w.tasks.get(&task)?;
            let p = d.project(t.project)?.clone();
            if let Err(e) = crate::worktrees::restore(d, task) {
                tracing::warn!(task = task.0, "the worktree could not be added again: {e}");
            }
            let wt = p.worktree(&d.cfg, task.0);
            let before = if s.kind == crate::ownersteps::KIND {
                // A steps chat has its own agent session, never the task agent's.
                Some(s.adapter_session.clone()).filter(|a| !a.is_empty())
            } else if s.adapter_session.is_empty() {
                crate::attention::session_for(d, task)
                    .ok()
                    .and_then(|v| v["session"].as_str().map(String::from))
            } else {
                Some(s.adapter_session.clone())
            };
            Some((p, wt, before))
        }),
        // A health session works in its own checkout of MASON's project (s432).
        None if s.kind == crate::health::KIND => crate::proposals::self_project(d).map(|(_, p)| {
            let dir = crate::health::checkout_dir(d, id);
            let wt = if dir.exists() { dir } else { p.path.clone() };
            (
                p.clone(),
                wt,
                Some(s.adapter_session.clone()).filter(|a| !a.is_empty()),
            )
        }),
        None => None,
    };
    let Some((project, wt, before)) = found else {
        say("the task or its project is gone");
        return None;
    };
    let adapter = crate::jobs::adapter_for(d, &project, &wt);
    // A steps chat: the agent advises, and its one tool stores revised steps.
    let steps_chat = s.kind == crate::ownersteps::KIND;
    let mut owned_text = text.to_string();
    let contract = if steps_chat {
        if s.adapter_session.is_empty() {
            if let Some(seed) = crate::ownersteps::seed_for_session(d, id) {
                owned_text = format!("{seed}\n\n# The owner writes\n{text}");
            }
        }
        steps_contract(d, id, s.turns)
    } else {
        None
    };
    let text = owned_text.as_str();
    let mut spec = SessionSpec::new(
        if steps_chat {
            StepKind::Steps
        } else {
            StepKind::Chat
        },
        text,
        &wt,
    );
    spec.contract = contract.clone();
    spec.env = project.agent_env.clone();
    spec.env.retain(|(k, _)| k != "MASON_TASK");
    if let Some(task) = task {
        spec.env.push(("MASON_TASK".into(), task.0.to_string()));
    }
    spec.tool_timeout = Duration::from_secs(120);
    spec.deadline = Some(TURN_DEADLINE);
    spec.run_key = Some(format!(
        "t{}r0chat{}x{}",
        task.map_or(0, |t| t.0),
        id,
        s.turns
    ));
    let started = match &before {
        Some(sid) => adapter.resume(sid, text.to_string(), spec),
        None => adapter.start(spec),
    };
    let mut handle = match started {
        Ok(h) => h,
        Err(e) => {
            say(&format!("the agent could not be started: {e}"));
            if let Some(c) = &contract {
                c.shutdown();
            }
            return None;
        }
    };
    d.owner_turns
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, handle.canceller());
    // A stop that came before the canceller was there.
    if stop_asked(d, id) {
        handle.canceller()();
    }
    let mut sid = None;
    let mut throttle = Throttle::new(PARTIAL_GAP_MS);
    while let Some(ev) = handle.next_event() {
        if let Some(x) = handle.session_id() {
            sid = Some(x);
        }
        if let AgentEvent::Finished(o) = ev {
            match o {
                _ if stop_asked(d, id) => {}
                Outcome::Accepted | Outcome::NoResult => {}
                other => {
                    let at = rec.newest;
                    if let Some(r) = rec.notice(
                        &d.store,
                        &format!("the turn ended: {other:?}"),
                        "ended",
                        now_ms(),
                    ) {
                        push(d, id, at, vec![r], true);
                    }
                }
            }
            break;
        }
        let now = now_ms();
        match &ev {
            AgentEvent::TextDelta(t) => {
                d.owner_partial
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry(id)
                    .or_default()
                    .push_str(t);
            }
            AgentEvent::Text(_) => {
                d.owner_partial
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
            }
            _ => {}
        }
        let at = rec.newest;
        let c = rec.event(&d.store, ev, now);
        if !c.rows.is_empty() {
            throttle.sent(now);
            push(d, id, at, c.rows, true);
            d.poke();
        } else if c.partial && throttle.allow(now) {
            push(d, id, at, vec![], true);
        }
    }
    if stop_asked(d, id) {
        let at = rec.newest;
        if let Some(r) = rec.notice(&d.store, "stopped by the owner", "stopped", now_ms()) {
            push(d, id, at, vec![r], true);
        }
    }
    if let Some(c) = &contract {
        c.shutdown();
    }
    handle.session_id().or(sid)
}

/// The contract a steps chat's agent talks to: `revise_steps` stores a new version of the steps.
/// `None` if its socket could not be made.
fn steps_contract(
    d: &Arc<Daemon>,
    id: u64,
    turns: u32,
) -> Option<mason_adapter_api::ContractHandle> {
    use mason_adapter_api::contract::NoChecks;
    let contract = mason_adapter_api::ContractHandle::new(StepKind::Steps, Box::new(NoChecks));
    let weak = Arc::downgrade(d);
    contract.set_on_state(Arc::new(move |tool, args| {
        let d = weak.upgrade().ok_or("MASON is shutting down")?;
        if tool == "revise_steps" {
            crate::ownersteps::revise(&d, id, args)
        } else {
            Err(format!("{tool} is not available in a steps chat"))
        }
    }));
    crate::ownersteps::attach_hosts(&contract, d);
    contract
        .serve(&d.cfg.sockets_dir().join(format!("steps{id}x{turns}.sock")))
        .ok()?;
    Some(contract)
}

/// A tool call as one line.
pub fn tool_line(name: &str, summary: &str) -> String {
    let one: String = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    let one: String = one.chars().take(200).collect();
    if one.is_empty() {
        name.to_string()
    } else {
        format!("{name}: {one}")
    }
}

/// End a session. A turn in flight is stopped. Idempotent.
pub fn end(d: &Arc<Daemon>, id: u64, _who: &str) -> Result<(), String> {
    d.store
        .owner_session(id)
        .map_err(|e| e.to_string())?
        .ok_or("no such session")?;
    d.store
        .set_owner_session_state(id, "ended", now_ms())
        .map_err(|e| e.to_string())?;
    crate::health::remove_checkout(d, id);
    if let Some(c) = d
        .owner_turns
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned()
    {
        c();
    }
    d.poke();
    Ok(())
}

fn stop_asked(d: &Daemon, id: u64) -> bool {
    d.owner_stops
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&id)
}

/// Stop the turn in flight and keep the session: it stays `open` with its adapter session id, so
/// the next message resumes. A notice says so. `Ok(false)` when no turn is in flight.
pub fn stop(d: &Arc<Daemon>, id: u64) -> Result<bool, String> {
    let s = d
        .store
        .owner_session(id)
        .map_err(|e| e.to_string())?
        .ok_or("no such session")?;
    if s.state != "working" {
        return Ok(false);
    }
    d.owner_stops
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id);
    let c = d
        .owner_turns
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned();
    if let Some(c) = c {
        c();
    }
    d.poke();
    Ok(true)
}

/// What the adapter of a session can do, and its name, for the clients (`None` when the session's
/// project is gone).
pub fn provider_json(d: &Arc<Daemon>, s: &OwnerSessionRow) -> Option<Value> {
    let project = match s.task {
        Some(task) => {
            let w = d.world().ok()?;
            let t = w.tasks.get(&TaskId(task))?;
            d.project(t.project)?.clone()
        }
        None => crate::proposals::self_project(d)?.1.clone(),
    };
    let (name, caps) = crate::jobs::provider_caps(&project);
    Some(json!({"provider": name, "caps": caps_json(&caps)}))
}

pub fn caps_json(c: &AgentCaps) -> Value {
    json!({"text_deltas": c.text_deltas, "resume": c.resume, "plan_reports": c.plan_reports})
}

pub fn session_json(s: &OwnerSessionRow) -> Value {
    json!({
        "id": s.id,
        "task": s.task,
        "kind": s.kind,
        "account": s.account,
        "opened_by": s.opened_by,
        "opened_ms": s.opened_ms,
        "last_activity_ms": s.last_ms,
        "turns": s.turns,
        "state": s.state,
        "working": s.state == "working",
    })
}

/// A message as the clients get it: `role` for older clients, `kind` and `meta` for the one model.
pub fn message_json(m: &OwnerMessageRow) -> Value {
    let kind = if m.kind.is_empty() { &m.role } else { &m.kind };
    let meta: Value = serde_json::from_str(&m.meta).unwrap_or_else(|_| json!({}));
    json!({"id": m.id, "role": m.role, "text": m.text, "at_ms": m.at_ms,
           "kind": kind, "meta": if meta.is_object() { meta } else { json!({}) }})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_draft_names_the_task_its_failure_and_what_is_expected() {
        let t = draft_prompt(7, "Fix it", "The body", "failed", "tests red", "", None, "");
        assert!(t.contains("task #7") && t.contains("Fix it") && t.contains("The body"));
        assert!(t.contains("State: failed") && t.contains("tests red"));
        assert!(t.contains("(nothing was recorded)") && t.contains("(no logs)"));
        assert!(t.contains("# What I expect"));
    }

    fn store() -> (tempfile::TempDir, mason_store::Store, u64) {
        let d = tempfile::tempdir().unwrap();
        let s = mason_store::Store::open(d.path().join("m.db")).unwrap();
        let id = s
            .add_owner_session(None, "task", "default", "brian", 1)
            .unwrap();
        (d, s, id)
    }

    fn meta(m: &OwnerMessageRow) -> Value {
        serde_json::from_str(&m.meta).unwrap()
    }

    #[test]
    fn every_event_kind_is_stored_as_the_right_kind_with_its_meta() {
        use mason_adapter_api::{PlanStatus, TokenReport};
        let (_d, s, id) = store();
        let mut rec = Rec::new(id, 0);
        let items = |done: bool| {
            vec![
                PlanItem {
                    text: "a".into(),
                    status: if done {
                        PlanStatus::Done
                    } else {
                        PlanStatus::Doing
                    },
                },
                PlanItem {
                    text: "b".into(),
                    status: PlanStatus::Pending,
                },
            ]
        };
        let events = vec![
            AgentEvent::Model("claude-x".into()),
            AgentEvent::TextDelta("He".into()),
            AgentEvent::TextDelta("llo".into()),
            AgentEvent::Text("Hello".into()),
            AgentEvent::ToolCall {
                name: "Read".into(),
                summary: "Reading a.rs".into(),
            },
            AgentEvent::FileEdit {
                tool: "Edit".into(),
                path: "a.rs".into(),
                old: Some("x".into()),
                new: "y".into(),
                truncated: false,
                turn: 1,
            },
            AgentEvent::Plan {
                items: items(false),
            },
            AgentEvent::Plan { items: items(true) },
            AgentEvent::Context {
                used: 500,
                window: 1000,
            },
            AgentEvent::ApiRetry {
                attempt: 2,
                status: Some(529),
                delay_ms: Some(10),
            },
            AgentEvent::Tokens(TokenReport {
                input: Some(10),
                output: Some(5),
                cache_read: None,
                cache_create: None,
                cost_usd: Some(0.5),
            }),
        ];
        let mut partials = vec![];
        for (n, ev) in events.into_iter().enumerate() {
            let c = rec.event(&s, ev, 10 + n as u64);
            partials.push(rec.partial.clone());
            let _ = c;
        }
        // The partial text grew with the deltas and went with the whole text.
        assert_eq!(&partials[1..4], ["He", "Hello", ""]);
        let m = s.owner_messages(id, 0).unwrap();
        let kinds: Vec<&str> = m.iter().map(|m| m.kind.as_str()).collect();
        // One status row and one plan row for the turn, however often they moved.
        assert_eq!(kinds, ["status", "agent", "tool", "edit", "plan", "notice"]);
        assert_eq!((m[1].role.as_str(), m[1].text.as_str()), ("agent", "Hello"));
        assert_eq!(
            meta(&m[2]),
            json!({"name": "Read", "input": "Reading a.rs"})
        );
        assert_eq!(
            meta(&m[3]),
            json!({"path": "a.rs", "tool": "Edit", "old": "x", "new": "y", "truncated": false})
        );
        assert_eq!(
            meta(&m[4])["items"][0],
            json!({"text": "a", "status": "done"})
        );
        assert_eq!(m[4].text, "plan: 1 of 2 done");
        assert_eq!(meta(&m[5])["what"], "retry");
        let st = meta(&m[0]);
        assert_eq!(st["model"], "claude-x");
        assert_eq!(st["context"], json!({"used": 500, "window": 1000}));
        assert_eq!(st["tokens"]["output"], 5);
        assert_eq!(m[0].text, "claude-x · 15 tokens · context 50%");
    }

    #[test]
    fn a_tool_calls_input_is_bounded_and_empty_text_stores_nothing() {
        let (_d, s, id) = store();
        let mut rec = Rec::new(id, 0);
        rec.event(
            &s,
            AgentEvent::ToolCall {
                name: "Bash".into(),
                summary: "x".repeat(5000),
            },
            1,
        );
        assert!(rec
            .event(&s, AgentEvent::Text("  \n".into()), 2)
            .rows
            .is_empty());
        let m = s.owner_messages(id, 0).unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!(meta(&m[0])["input"].as_str().unwrap().len(), TOOL_INPUT_MAX);
    }

    #[test]
    fn message_json_reads_an_old_row_as_its_role() {
        let (_d, s, id) = store();
        s.add_owner_message(id, "agent", "old", 1).unwrap();
        let m = s.owner_messages(id, 0).unwrap();
        let v = message_json(&m[0]);
        assert_eq!(
            (v["role"].as_str(), v["kind"].as_str()),
            (Some("agent"), Some("agent"))
        );
        assert_eq!(v["meta"], json!({}));
    }

    #[test]
    fn partial_pushes_are_coalesced_by_the_clock_it_is_given() {
        let mut t = Throttle::new(PARTIAL_GAP_MS);
        // A burst of a hundred deltas, one every millisecond, is one push per gap.
        let sent = (0..100u64).filter(|ms| t.allow(*ms)).count();
        assert_eq!(sent, 1);
        let mut t = Throttle::new(PARTIAL_GAP_MS);
        let sent = (0..1000u64).filter(|ms| t.allow(*ms)).count();
        assert_eq!(sent, 10);
        // A message push holds the partial ones back from there.
        let mut t = Throttle::new(PARTIAL_GAP_MS);
        assert!(t.allow(0));
        t.sent(150);
        assert!(!t.allow(200));
        assert!(t.allow(250));
    }

    #[test]
    fn a_tool_call_is_one_short_line() {
        assert_eq!(tool_line("Read", ""), "Read");
        assert_eq!(tool_line("Bash", "ls\n  -la"), "Bash: ls -la");
        assert!(tool_line("Bash", &"x".repeat(900)).len() < 220);
    }
}
