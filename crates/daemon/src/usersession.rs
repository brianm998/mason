// SPDX-License-Identifier: GPL-3.0-or-later

//! Owner sessions (s364, decision 0357): the owner's conversation with an agent, held by the
//! daemon and not by a terminal.
//!
//! A session has an id, an optional task (a later stage adds sessions about no task), a kind
//! (`task` now), who opened it and when, its last activity, its turn count and a state: `open`,
//! `working` while a turn is in flight, or `ended`. Its messages are stored in order in one model
//! for every provider (task 1620, docs/stages/s1617.md): a `kind` (`owner`, `agent`, `tool`,
//! `edit`, `plan`, `status`, `notice`, and `choices` and `suggestion` from the chat tools of task
//! 2263) and a JSON `meta`, with the older `role` kept.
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
//!
//! A session handed to the provider's app (task 4274) cannot be watched, so it holds its task's
//! next step ([`hold`]) and takes no message until the owner says Done ([`done`]), or
//! `idle_end_h` hours after the hand-off.

use crate::contract_token::ServeSession;
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::{Access, AgentCaps, AgentEvent, Outcome, PlanItem, SessionSpec, StepKind};
use mason_core::*;
use mason_store::owner_sessions::{OwnerMessageRow, OwnerSessionRow};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// The session kind of a conversation about a task.
pub const KIND_TASK: &str = "task";

/// The session kind of a conversation about a project problem (a red base, a freeze, a red batch,
/// a failed release): a session of the project, in its diagnosis' worktree.
pub const KIND_PROBLEM: &str = "problem";

/// The seed rows of a problem's chat, each with the diagnosis it is about.
fn problem_seeds(d: &Daemon, session: u64) -> Vec<(u64, OwnerMessageRow)> {
    d.store
        .owner_messages(session, 0)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|m| {
            let meta: Value = serde_json::from_str(&m.meta).ok()?;
            Some((meta["diagnosis"].as_u64()?, m))
        })
        .collect()
}

/// Why a task's next agent step waits while a session is replying.
pub const HOLD_REASON: &str = "owner session replying";

/// The wait class of a step held for a session that is open in an app. Health does not count
/// such a wait as stuck: only the owner ends it.
pub const APP_HOLD_CLASS: &str = "owner-app-session";

/// The refusal for what would write to a session that is open in `app`.
fn open_elsewhere(id: u64, app: &str) -> String {
    format!(
        "session #{id} is open in {app}; press Done (`mason session done {id}`) to continue it here"
    )
}

/// A turn is cut off after this long.
const TURN_DEADLINE: Duration = Duration::from_secs(1800);

/// At start: a turn that was in flight did not survive, so say so in its transcript; and end the
/// sessions nobody has written to for too long, from now on.
pub fn on_start(d: &Arc<Daemon>) {
    let _ = d.store.interrupt_owner_sessions(now_ms());
    crate::bg::spawn_loop(d, "owner-sessions", move |weak| {
        crate::bg::sleep(Duration::from_secs(60));
        let Some(d) = weak.upgrade() else {
            return false;
        };
        end_idle(&d, now_ms());
        true
    });
}

/// End every idle session with no message for `idle_end_h` hours. Returns the ids. A session
/// handed off that long ago is released (not ended): it is open again.
pub fn end_idle(d: &Arc<Daemon>, now: u64) -> Vec<u64> {
    let hours = d.cfg.idle_end_h;
    if hours == 0 {
        return vec![];
    }
    let limit = hours.saturating_mul(3_600_000);
    let mut ended = vec![];
    for s in d.store.open_owner_sessions().unwrap_or_default() {
        if s.handoff()
            .is_some_and(|(_, at)| now.saturating_sub(at) >= limit)
        {
            release(
                d,
                &s,
                &format!("the hand-off ended by itself after {hours} h; the task goes on"),
                "mason",
                now,
            );
        } else if s.state == "open" && now.saturating_sub(s.last_ms) >= limit {
            let _ = d.store.add_owner_message(
                s.id,
                "tool",
                &format!("the session ended: no message for {hours} h"),
                now,
            );
            let _ = d.store.set_owner_session_state(s.id, "ended", now);
            crate::setup_session::remove_checkout(d, s.id);
            crate::health::remove_checkout(d, s.id);
            crate::owneraction_help::remove_checkout(d, s.id);
            crate::newproject::remove_scratch(d, s.id);
            if s.kind == crate::newproject_plan::KIND {
                crate::newproject_plan::on_end(d, s.id);
            }
            ended.push(s.id);
        }
    }
    if !ended.is_empty() {
        d.poke();
    }
    ended
}

/// Is an owner session replying about this task?
pub fn replying(d: &Daemon, task: TaskId) -> bool {
    d.store
        .open_owner_sessions()
        .unwrap_or_default()
        .iter()
        .any(|s| s.task == Some(task.0) && s.state == "working")
}

/// Why the task's next agent step waits for the owner's sessions, with the wait's class: one is
/// replying, or one is open in an app. `None`: nothing holds it.
pub fn hold(d: &Daemon, task: TaskId) -> Option<(String, &'static str)> {
    let mine: Vec<OwnerSessionRow> = d
        .store
        .open_owner_sessions()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.task == Some(task.0))
        .collect();
    if let Some((app, _)) = mine.iter().find_map(OwnerSessionRow::handoff) {
        let on = format!("the session is open in {app}; Done releases it");
        return Some((on, APP_HOLD_CLASS));
    }
    mine.iter()
        .any(|s| s.state == "working")
        .then(|| (HOLD_REASON.to_string(), "owner-session"))
}

/// Mark the session as open in its provider's app, once the caller has opened it.
pub fn handed_off(d: &Arc<Daemon>, id: u64) -> Result<OwnerSessionRow, (u16, String)> {
    let s = stored(d, id)?;
    handoff::stays_in_mason(&s.kind)?;
    let project = project_of(d, &s)
        .ok_or_else(|| (409, "The session's project is unavailable.".to_string()))?;
    let provider = crate::adapter_registry::desc(provider_of(d, &s.account, &project)).name;
    let at = now_ms();
    if !d
        .store
        .hand_off_owner_session(id, provider, at)
        .map_err(|e| (500, e.to_string()))?
    {
        return Err((
            409,
            format!(
                "session #{id} ({}) cannot be handed to a {provider} app",
                s.state
            ),
        ));
    }
    let s = stored(d, id)?;
    if let Some((app, _)) = s.handoff() {
        let text = format!("the session was opened in {app}; Done releases it");
        notice_of(d, id, &text, json!({"what": "handed_off", "app": app}), at);
    }
    d.poke();
    Ok(s)
}

/// Done: end the hand-off. The session is open again.
pub fn done(d: &Arc<Daemon>, id: u64, who: &str) -> Result<OwnerSessionRow, (u16, String)> {
    let s = stored(d, id)?;
    if s.handoff().is_none() {
        return Err((409, format!("session #{id} is not handed off")));
    }
    release(d, &s, "Done: the session is back in MASON", who, now_ms());
    d.poke();
    stored(d, id)
}

fn stored(d: &Daemon, id: u64) -> Result<OwnerSessionRow, (u16, String)> {
    d.store
        .owner_session(id)
        .map_err(|e| (500, e.to_string()))?
        .ok_or_else(|| (404, format!("No session #{id}.")))
}

/// A handed off session is `open` again, with a notice saying why.
fn release(d: &Arc<Daemon>, s: &OwnerSessionRow, text: &str, who: &str, now: u64) {
    let _ = d.store.set_owner_session_state(s.id, "open", now);
    notice_of(
        d,
        s.id,
        text,
        json!({"what": "handoff_ended", "by": who}),
        now,
    );
}

/// A stored notice with its meta, pushed to the sockets.
fn notice_of(d: &Arc<Daemon>, id: u64, text: &str, meta: Value, at: u64) {
    if let Ok(mid) =
        d.store
            .add_owner_message_kind(id, "tool", "notice", text, &meta.to_string(), at)
    {
        push(
            d,
            id,
            mid.saturating_sub(1),
            vec![row(mid, "tool", "notice", text, &meta, at)],
            false,
        );
    }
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
    open_for_task_with(d, task, who, confirm, &Settings::default())
}

/// [`open_for_task`] with the account, model, effort and access the owner chose for it (task
/// 1621). On an open session they change it, as `settings` does.
pub fn open_for_task_with(
    d: &Arc<Daemon>,
    task: TaskId,
    who: &str,
    confirm: bool,
    chosen: &Settings,
) -> Result<Opened, OpenError> {
    let w = d.world().map_err(|e| OpenError::Other(e.to_string()))?;
    let t = w
        .tasks
        .get(&task)
        .ok_or_else(|| OpenError::Other("no such task".into()))?;
    let account = d.account_of_task(t);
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
    let session = if chosen.is_empty() {
        session
    } else {
        match settings(d, session.id, chosen, who) {
            Ok(s) => s,
            Err(e) => {
                if created {
                    let _ = d
                        .store
                        .set_owner_session_state(session.id, "ended", now_ms());
                    d.poke();
                }
                return Err(OpenError::Other(e));
            }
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

/// What the owner chose for a session: any of these may be left out. A model or effort of ""
/// goes back to the account's own default.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub account: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// `read_only` or `write`.
    pub access: Option<String>,
}

impl Settings {
    /// From a request body: `account`, `model`, `effort`, `access`.
    pub fn from_json(v: &Value) -> Settings {
        let get = |k: &str| v[k].as_str().map(|s| s.trim().to_string());
        Settings {
            account: get("account").filter(|s| !s.is_empty()),
            model: get("model"),
            effort: get("effort"),
            access: get("access").filter(|s| !s.is_empty()),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.account.is_none()
            && self.model.is_none()
            && self.effort.is_none()
            && self.access.is_none()
    }
}

/// The most characters of the stored transcript a replay (or a catch-up) carries. Over it, the
/// oldest messages are left out and the text says so.
pub const REPLAY_MAX_CHARS: usize = 60_000;

/// The project a session works in (`None` when its task or the health project is gone).
fn project_of(d: &Daemon, s: &OwnerSessionRow) -> Option<crate::config::ProjectCfg> {
    if let Some(p) = s.project {
        return d.project(ProjectId(p)).cloned();
    }
    match s.task {
        Some(task) => {
            let w = d.world().ok()?;
            let t = w.tasks.get(&TaskId(task))?;
            d.project(t.project).cloned()
        }
        None => crate::proposals::self_project(d).map(|(_, p)| p.clone()),
    }
}

/// Kinds whose chat is read-only by its own step kind (an adapter's read-only mode does not apply).
/// A release or CI setup is one: its step kind has no tool that edits the tree, and it changes the
/// project by filing tasks through MASON's tools, which Claude's plan mode refuses.
fn advises_only(kind: &str) -> bool {
    kind == crate::ownersteps::KIND
        || kind == crate::owneraction_help::KIND
        || kind == crate::reviewchat::KIND
        || crate::setup_session::of(kind).is_some()
        || kind == crate::newproject_plan::KIND
}

/// The access an owner chat's agent is started with: none for a kind that is read-only by its
/// own step kind, so the adapter starts it in its normal mode and MASON's tools work; otherwise
/// the session's own, read-only when unset.
fn chat_access(kind: &str, access: &str) -> Option<Access> {
    (!advises_only(kind)).then(|| Access::parse(access).unwrap_or(Access::ReadOnly))
}

/// The provider of a session's account; the project's own when the account is not registered.
fn provider_of(
    d: &Daemon,
    account: &str,
    project: &crate::config::ProjectCfg,
) -> crate::config::Provider {
    d.accounts
        .iter()
        .find(|a| a.name == account)
        .map_or(project.agent().provider, |a| a.adapter)
}

/// Why a read-only chat cannot be made on this adapter, or `None` when it can.
fn no_read_only(provider: crate::config::Provider, account: &str) -> Option<String> {
    let (name, caps) = crate::jobs::provider_caps_of(provider);
    (!caps.read_only_mode).then(|| {
        format!(
            "the {name} adapter (account {account}) has no read-only mode, so a read-only chat \
             cannot be made on it; set the access to write, or use another account"
        )
    })
}

/// What the adapter's own catalogue says about each model, by slug: its display name, whether
/// it is offered, the efforts it takes and its default. Empty for an adapter with no catalogue.
fn model_efforts_json(caps: &mason_adapter_api::AgentCaps) -> Value {
    let mut m = serde_json::Map::new();
    for i in &caps.model_efforts {
        m.insert(
            i.slug.clone(),
            json!({"display_name": i.display_name, "offered": i.offered,
                   "efforts": i.efforts, "default_effort": i.default_effort}),
        );
    }
    Value::Object(m)
}

/// The refusal for an effort the catalogue says `model` lacks, naming what it takes.
fn model_lacks_effort(
    caps: &mason_adapter_api::AgentCaps,
    model: &str,
    effort: &str,
) -> Option<String> {
    let info = caps.model_efforts.iter().find(|i| i.slug == model)?;
    (!info.efforts.is_empty() && !info.efforts.iter().any(|e| e == effort)).then(|| {
        format!(
            "the model {model} takes the efforts: {}",
            info.efforts.join(", ")
        )
    })
}

/// The accounts a chat can use, with what each adapter says it can do: the clients build their
/// picker from this and never from a list of their own.
pub fn choices(d: &Daemon) -> Value {
    let accounts: Vec<Value> = d
        .accounts
        .iter()
        .map(|a| {
            let desc = crate::adapter_registry::desc(a.adapter);
            let (adapter, caps) = crate::jobs::provider_caps_of(a.adapter);
            let mut models = caps.models.clone();
            // The account's own default model leads.
            if let Some(m) = &a.model {
                models.retain(|x| x != m);
                models.insert(0, m.clone());
            }
            json!({
                "account": a.name,
                "provider": desc.name,
                "adapter": adapter,
                "billing": a.billing.name(),
                "default_model": a.model,
                "models": models,
                "effort_levels": caps.effort_levels,
                "model_efforts": model_efforts_json(&caps),
                "read_only": caps.read_only_mode,
                "model_on_resume": caps.model_on_resume,
                "resume": caps.resume,
                "review_chat": caps.mcp,
                "review_chat_refused": crate::reviewchat::cannot_run(d, &a.name),
            })
        })
        .collect();
    json!({"accounts": accounts, "access": ["read_only", "write"], "default_access": "read_only"})
}

/// Change a session's account, model, effort or access between turns. Refused while it is
/// `working` or after it ended. Changing the account keeps the old account's adapter session, so
/// switching back resumes it; an account with none starts one on the next turn, which is given
/// the stored transcript. Changing the model on an adapter that cannot resume with another model
/// does the same. Changing to `write` is recorded as an intervention.
pub fn settings(
    d: &Arc<Daemon>,
    id: u64,
    chosen: &Settings,
    who: &str,
) -> Result<OwnerSessionRow, String> {
    let s = d
        .store
        .owner_session(id)
        .map_err(|e| e.to_string())?
        .ok_or("no such session")?;
    match s.state.as_str() {
        "ended" => return Err("the session has ended; reopen it first".into()),
        "working" => return Err("the agent is still replying".into()),
        _ => {}
    }
    // A session whose project is gone can still be set up; its provider is the account's.
    let project = project_of(d, &s);
    let account = chosen.account.clone().unwrap_or_else(|| s.account.clone());
    let acct = d.accounts.iter().find(|a| a.name == account);
    if chosen.account.is_some() && acct.is_none() {
        let known: Vec<&str> = d.accounts.iter().map(|a| a.name.as_str()).collect();
        return Err(format!(
            "no account {account}; the accounts are: {}",
            known.join(", ")
        ));
    }
    let provider = acct.map_or_else(
        || {
            project
                .as_ref()
                .map_or(crate::config::Provider::Claude, |p| p.agent().provider)
        },
        |a| a.adapter,
    );
    let (adapter, caps) = crate::jobs::provider_caps_of(provider);
    let switched = account != s.account;
    let model = match &chosen.model {
        Some(m) => m.clone(),
        None if switched => String::new(),
        None => s.model.clone(),
    };
    let effort = match &chosen.effort {
        Some(e) => e.clone(),
        None if switched => String::new(),
        None => s.effort.clone(),
    };
    if !effort.is_empty() && !caps.effort_levels.contains(&effort) {
        return Err(if caps.effort_levels.is_empty() {
            format!("the {adapter} adapter takes no effort level")
        } else {
            format!(
                "the {adapter} adapter's effort levels are: {}",
                caps.effort_levels.join(", ")
            )
        });
    }
    let model_now = if model.is_empty() {
        acct.and_then(|a| a.model.clone()).unwrap_or_default()
    } else {
        model.clone()
    };
    if !effort.is_empty() {
        if let Some(e) = model_lacks_effort(&caps, &model_now, &effort) {
            return Err(e);
        }
    }
    let access = match &chosen.access {
        Some(a) => Access::parse(a)
            .ok_or_else(|| format!("access is read_only or write, not {a:?}"))?
            .name()
            .to_string(),
        None => s.access.clone(),
    };
    if access == "write"
        && (s.kind == crate::health::KIND
            || s.kind == crate::reviewchat::KIND
            || s.kind == crate::owneraction_help::KIND)
    {
        return Err(format!("a {} session is read-only", s.kind));
    }
    if let Some(setup) = crate::setup_session::of(&s.kind).filter(|_| access == "write") {
        return Err(format!(
            "a {} session is read-only: it files tasks instead",
            setup.name
        ));
    }
    // A steps chat advises only, by its own kind: access does not apply to it.
    if access == "read_only" && !advises_only(&s.kind) {
        if let Some(why) = no_read_only(provider, &account) {
            return Err(why);
        }
    }
    let (mut sess, mut seen) = (s.adapter_session.clone(), s.seen);
    if switched {
        if !sess.is_empty() {
            d.store
                .stash_account_session(id, &s.account, &sess, seen)
                .map_err(|e| e.to_string())?;
        }
        let back = d
            .store
            .stashed_account_session(id, &account)
            .map_err(|e| e.to_string())?;
        (sess, seen) = back.map_or((String::new(), 0), |b| (b.adapter_session, b.seen));
    } else if model != s.model && !caps.model_on_resume {
        (sess, seen) = (String::new(), 0);
    }
    if (account.as_str(), &model, &effort, &access, &sess)
        == (
            s.account.as_str(),
            &s.model,
            &s.effort,
            &s.access,
            &s.adapter_session,
        )
    {
        return Ok(s);
    }
    if let Some((app, _)) = s.handoff() {
        return Err(open_elsewhere(id, app));
    }
    d.store
        .set_owner_session_settings(id, &account, &model, &effort, &access, &sess, seen)
        .map_err(|e| e.to_string())?;
    if access == "write" && s.access != "write" {
        crate::attention::intervene(
            d,
            "session_write",
            s.task.map(TaskId),
            who,
            &format!("session #{id}"),
            "",
        );
    }
    let text = format!(
        "settings: {account} ({}), model {}, effort {}, access {access}",
        crate::adapter_registry::desc(provider).name,
        if model.is_empty() { "default" } else { &model },
        if effort.is_empty() {
            "default"
        } else {
            &effort
        },
    );
    let meta = json!({"what": "settings", "account": account, "provider":
        crate::adapter_registry::desc(provider).name, "model": model, "effort": effort,
        "access": access, "by": who});
    let at = now_ms();
    if let Ok(mid) =
        d.store
            .add_owner_message_kind(id, "tool", "notice", &text, &meta.to_string(), at)
    {
        push(
            d,
            id,
            mid.saturating_sub(1),
            vec![row(mid, "tool", "notice", &text, &meta, at)],
            false,
        );
    }
    d.poke();
    d.store
        .owner_session(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "no such session".into())
}

/// Open an ended session again: its adapter session is resumed by the next message. The health
/// checkout of an ended health session is gone for good; it reopens read-only in the project's
/// own directory.
pub fn reopen(d: &Arc<Daemon>, id: u64, who: &str) -> Result<OwnerSessionRow, String> {
    let s = d
        .store
        .owner_session(id)
        .map_err(|e| e.to_string())?
        .ok_or("no such session")?;
    if s.state != "ended" {
        return Err(format!("session #{id} is not ended ({})", s.state));
    }
    if s.kind == crate::health::KIND {
        if let Some(o) = crate::health::open_session(d) {
            return Err(format!("health session #{} is already open", o.id));
        }
        // Never the writable kind: the checkout it had is gone.
        d.store
            .set_owner_session_settings(
                id,
                &s.account,
                &s.model,
                &s.effort,
                "read_only",
                &s.adapter_session,
                s.seen,
            )
            .map_err(|e| e.to_string())?;
    } else if let Some(setup) = crate::setup_session::of(&s.kind) {
        if let Some(o) = s
            .project
            .and_then(|p| crate::setup_session::open_of(d, setup, ProjectId(p)))
        {
            return Err(format!(
                "{} session #{} is already open for this project",
                setup.name, o.id
            ));
        }
    } else if s.kind == crate::reviewchat::KIND {
        if let Some(o) = crate::reviewchat::open_session(d) {
            return Err(format!("review session #{} is already open", o.id));
        }
    } else if s.kind == crate::owneraction_help::KIND {
        if let Some(o) = s
            .task
            .and_then(|t| crate::owneraction_help::open_of(d, TaskId(t)))
        {
            return Err(format!(
                "help session #{} is already open for this task",
                o.id
            ));
        }
    } else if let Some(task) = s.task {
        if let Some(o) = open_of(d, TaskId(task)) {
            return Err(format!("task #{task} already has session #{} open", o.id));
        }
    }
    d.store
        .reopen_owner_session(id, now_ms())
        .map_err(|e| e.to_string())?;
    let at = now_ms();
    let text = format!(
        "the session was reopened{}",
        if s.kind == crate::health::KIND {
            " (read-only, in the project's directory)"
        } else {
            ""
        }
    );
    let meta = json!({"what": "reopened", "by": who});
    if let Ok(mid) =
        d.store
            .add_owner_message_kind(id, "tool", "notice", &text, &meta.to_string(), at)
    {
        push(
            d,
            id,
            mid.saturating_sub(1),
            vec![row(mid, "tool", "notice", &text, &meta, at)],
            false,
        );
    }
    crate::attention::intervene(
        d,
        "reopen_session",
        s.task.map(TaskId),
        who,
        &format!("session #{id}"),
        "",
    );
    d.poke();
    d.store
        .owner_session(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "no such session".into())
}

/// The sessions to list: the open ones, or every one with `all`; only a task's with `task`.
pub fn list(d: &Daemon, all: bool, task: Option<u64>) -> Result<Vec<OwnerSessionRow>, String> {
    let rows = if all {
        d.store.all_owner_sessions(task)
    } else {
        d.store.open_owner_sessions()
    }
    .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .filter(|s| task.is_none_or(|t| s.task == Some(t)))
        .collect())
}

/// One message as a line (or a few) of a transcript for an agent that was not there. Status rows
/// are left out: they are figures, not conversation.
fn transcript_line(m: &OwnerMessageRow) -> Option<String> {
    let one = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
    match m.kind.as_str() {
        "owner" => Some(format!("Owner: {}", m.text.trim())),
        "agent" => Some(format!("Agent: {}", m.text.trim())),
        "status" | "plan" => None,
        "notice" => Some(format!("(notice) {}", one(&m.text))),
        "choices" => Some(choices_line(m)),
        // A suggested reply is for the owner's message box, not the conversation.
        "suggestion" => None,
        // A tool call or edit, one line.
        _ => Some(format!(
            "(tool) {}",
            one(&m.text).chars().take(200).collect::<String>()
        )),
    }
}

/// A `choices` row as one transcript line: "(offered choices) <question>: 1. a 2. b (recommended)".
fn choices_line(m: &OwnerMessageRow) -> String {
    let one = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
    let meta: Value = serde_json::from_str(&m.meta).unwrap_or_else(|_| json!({}));
    let Some(opts) = meta["options"].as_array() else {
        return format!("(offered choices) {}", one(&m.text));
    };
    let rec = meta["recommended"].as_u64();
    let list: Vec<String> = opts
        .iter()
        .enumerate()
        .map(|(i, o)| {
            format!(
                "{}. {}{}",
                i + 1,
                one(o["label"].as_str().unwrap_or("")),
                if rec == Some(i as u64) {
                    " (recommended)"
                } else {
                    ""
                }
            )
        })
        .collect();
    format!(
        "(offered choices) {}: {}",
        one(meta["question"].as_str().unwrap_or("")),
        list.join(" ")
    )
}

/// The stored transcript for an agent taking over: owner and agent messages in full, tool rows as
/// one line each, at most `max` characters. When it is longer, the oldest messages are left out
/// and the first line says how many. "" when no owner or agent message is in it.
pub fn render_transcript(rows: &[OwnerMessageRow], max: usize) -> String {
    if !rows.iter().any(|m| m.kind == "owner" || m.kind == "agent") {
        return String::new();
    }
    let lines: Vec<String> = rows.iter().filter_map(transcript_line).collect();
    let mut kept: Vec<&String> = vec![];
    let mut used = 0usize;
    for l in lines.iter().rev() {
        let n = l.chars().count() + 1;
        if used + n > max && !kept.is_empty() {
            break;
        }
        used += n;
        kept.push(l);
    }
    kept.reverse();
    let mut out = String::new();
    let cut = lines.len() - kept.len();
    if cut > 0 {
        out.push_str(&format!(
            "[The {cut} oldest of {} lines were cut: this transcript is bounded to {max} \
             characters, newest kept.]\n",
            lines.len()
        ));
    }
    for (i, l) in kept.iter().enumerate() {
        let l: String = if i == 0 && l.chars().count() + 1 > max {
            // A single line longer than the bound: its end is what is kept.
            let skip = l.chars().count().saturating_sub(max);
            format!("[cut] {}", l.chars().skip(skip).collect::<String>())
        } else {
            (*l).clone()
        };
        out.push_str(&l);
        out.push('\n');
    }
    out
}

/// The first prompt of an adapter session that takes over a conversation another one had: the
/// task's draft (when there is one), the transcript, then the owner's new message.
pub fn replay_prompt(draft: Option<&str>, transcript: &str, text: &str) -> String {
    let mut p = String::from(
        "You are taking over a conversation between the owner and another agent, possibly on \
         another provider. Everything it said and did is below; you have none of its memory.\n\n",
    );
    if let Some(dr) = draft {
        p.push_str(&format!(
            "# How the conversation began\n{}\n\n",
            dr.trim_end()
        ));
    }
    p.push_str(&format!(
        "# The conversation so far\n{}\n# The owner writes\n{text}",
        transcript
    ));
    p
}

/// The prompt of a resumed session that was away while another account answered: what it missed,
/// then the owner's new message.
pub fn catch_up_prompt(transcript: &str, text: &str) -> String {
    format!(
        "# What was said while you were away (another agent answered)\n{transcript}\n\
         # The owner writes\n{text}"
    )
}

/// The owner's message: stored at once, answered by a turn on its own thread. `Err` if the
/// session is gone, ended or already replying.
pub fn post(d: &Arc<Daemon>, id: u64, text: &str, who: &str) -> Result<(), String> {
    post_answering(d, id, text, who, None)
}

/// [`post`] for a message that answers a question card: `answers` is the `choices` row's id, kept
/// in the owner row's meta as `{"answers": id}`. `Err` if that row is not a `choices` row of this
/// session.
pub fn post_answering(
    d: &Arc<Daemon>,
    id: u64,
    text: &str,
    who: &str,
    answers: Option<u64>,
) -> Result<(), String> {
    let principal = mason_core::access::Principal::OwnerLocal;
    post_from(d, id, text, who, answers, &principal)
}

/// [`post_answering`] for a request whose principal is known: what a message may apply (a CI
/// proposal) depends on who sent it.
pub(crate) fn post_from(
    d: &Arc<Daemon>,
    id: u64,
    text: &str,
    who: &str,
    answers: Option<u64>,
    principal: &mason_core::access::Principal,
) -> Result<(), String> {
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
    if let Some((app, _)) = s.handoff() {
        return Err(open_elsewhere(id, app));
    }
    if s.access != "write" && !advises_only(&s.kind) {
        if let Some(project) = project_of(d, &s) {
            if let Some(why) = no_read_only(provider_of(d, &s.account, &project), &s.account) {
                return Err(why);
            }
        }
    }
    if let Some(card) = answers {
        let is_card = d
            .store
            .owner_messages(id, 0)
            .map_err(|e| e.to_string())?
            .iter()
            .any(|m| m.id == card && m.kind == "choices");
        if !is_card {
            return Err(format!(
                "message {card} is not a question card of this session"
            ));
        }
    }
    let now = now_ms();
    // A New Project chat never keeps a secret the owner pasted: it is taken out of the stored
    // transcript and of what the agent is sent, and the owner is told.
    let (redacted, removed) = if s.kind == crate::newproject::KIND {
        crate::newproject::redact(text)
    } else {
        (text.to_string(), 0)
    };
    let text = redacted.as_str();
    let meta = answers.map_or_else(|| json!({}), |a| json!({"answers": a}));
    let stored_meta = if answers.is_some() {
        meta.to_string()
    } else {
        String::new()
    };
    let mid = d
        .store
        .add_owner_message_kind(id, "owner", "owner", text, &stored_meta, now)
        .map_err(|e| e.to_string())?;
    d.store
        .set_owner_session_state(id, "working", now)
        .map_err(|e| e.to_string())?;
    let first = row(mid, "owner", "owner", text, &meta, now);
    push(d, id, mid.saturating_sub(1), vec![first], true);
    let did = (s.kind == crate::ci_setup::KIND)
        .then(|| crate::ci_connect::on_owner_message(d, id, text, answers, who, principal))
        .flatten();
    if removed > 0 {
        notice(
            d,
            id,
            "something that looks like a token or secret was taken out of your message. Never \
             paste one here: put it in a file or an environment variable and give its \
             reference (env:NAME or file:/path) instead.",
            "secret_removed",
            mid,
        );
    }
    d.poke();
    let d2 = d.clone();
    let text = match did {
        Some(note) => format!("{text}\n\n# FROM MASON (not the owner)\n{note}"),
        None => text.to_string(),
    };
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

pub(crate) fn row(
    id: u64,
    role: &str,
    kind: &str,
    text: &str,
    meta: &Value,
    at: u64,
) -> OwnerMessageRow {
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
pub(crate) fn push(
    d: &Daemon,
    session: u64,
    after: u64,
    rows: Vec<OwnerMessageRow>,
    working: bool,
) {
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
    /// What names the turn (account, provider, requested model): the status row starts with it.
    info: serde_json::Map<String, Value>,
}

impl Rec {
    pub fn new(session: u64, newest: u64) -> Rec {
        Rec {
            session,
            partial: String::new(),
            plan: None,
            status: None,
            newest,
            info: Default::default(),
        }
    }

    /// The turn's account, provider and requested model, for its status row.
    pub fn with_turn(mut self, info: Value) -> Rec {
        if let Value::Object(m) = info {
            self.info = m;
        }
        self
    }

    /// A status row for a turn whose adapter reported nothing, so the transcript still names the
    /// account that answered.
    pub fn ensure_status(
        &mut self,
        store: &mason_store::Store,
        now: u64,
    ) -> Option<OwnerMessageRow> {
        if self.status.is_some() || self.info.is_empty() {
            return None;
        }
        let account = self.info.get("account").cloned().unwrap_or(Value::Null);
        self.status(store, "account", account, now)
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
            None => (None, self.info.clone()),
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
    if let Some(a) = meta["account"].as_str() {
        parts.push(match meta["provider"].as_str() {
            Some(p) => format!("{a} ({p})"),
            None => a.to_string(),
        });
    }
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

/// Resolve the same checkout and resumable conversation for a turn or an app handoff.
/// A turn excludes its new message when deciding whether the conversation has begun.
fn target(
    d: &Arc<Daemon>,
    s: &OwnerSessionRow,
    newest: u64,
) -> Option<(
    crate::config::ProjectCfg,
    std::path::PathBuf,
    Option<String>,
)> {
    let id = s.id;
    let task = s.task.map(TaskId);
    match task {
        // A help chat reads a detached checkout of the project's base, never a task worktree
        // (an owner-action task has none), and has its own agent session.
        Some(task) if s.kind == crate::owneraction_help::KIND => d.world().ok().and_then(|w| {
            let p = d.project(w.tasks.get(&task)?.project)?.clone();
            let wt = crate::owneraction_help::checkout(d, id, &p);
            Some((
                p,
                wt,
                Some(s.adapter_session.clone()).filter(|a| !a.is_empty()),
            ))
        }),
        Some(task) => d.world().ok().and_then(|w| {
            let t = w.tasks.get(&task)?;
            let p = d.project(t.project)?.clone();
            if let Err(e) = crate::worktrees::restore(d, task) {
                tracing::warn!(task = task.0, "the worktree could not be added again: {e}");
            }
            let help = (s.kind == KIND_TASK)
                .then(|| crate::ownersteps::help_target(d, id))
                .flatten();
            let wt = match &help {
                Some(h) if h.base => crate::diagcause::diag_worktree(d, h.diagnosis),
                _ => p.worktree(&d.cfg, task.0),
            };
            let before = if s.kind == crate::ownersteps::KIND || help.is_some() {
                // A steps chat has its own agent session, never the task agent's.
                Some(s.adapter_session.clone()).filter(|a| !a.is_empty())
            } else if s.adapter_session.is_empty() {
                // The task agent's latest session is the chat's start only on the task's own
                // account and only before the conversation has begun: another account cannot
                // resume it, and a later fresh start is given the transcript instead.
                let begun = d
                    .store
                    .owner_messages(id, 0)
                    .unwrap_or_default()
                    .iter()
                    .any(|m| m.id < newest && (m.kind == "owner" || m.kind == "agent"));
                if begun || s.account != d.account_of_task(t) {
                    None
                } else {
                    crate::attention::session_for(d, task)
                        .ok()
                        .and_then(|v| v["session"].as_str().map(String::from))
                }
            } else {
                Some(s.adapter_session.clone())
            };
            Some((p, wt, before))
        }),
        // A problem's chat works in the worktree of its diagnosis, at the project's base.
        None if s.kind == KIND_PROBLEM => s
            .project
            .and_then(|p| d.project(ProjectId(p)).cloned())
            .and_then(|p| {
                let diagnosis = problem_seeds(d, id).first()?.0;
                let wt = crate::diagcause::make_diag_worktree(d, diagnosis, &p)
                    .inspect_err(|e| tracing::warn!(session = id, "{e}"))
                    .ok()?
                    .0;
                Some((
                    p,
                    wt,
                    Some(s.adapter_session.clone()).filter(|a| !a.is_empty()),
                ))
            }),
        // A health session works in its own checkout of MASON's project (s432).
        None if s.kind == crate::health::KIND || s.kind == crate::reviewchat::KIND => {
            crate::proposals::self_project(d).map(|(_, p)| {
                let dir = crate::health::checkout_dir(d, id);
                let wt = if dir.exists() { dir } else { p.path.clone() };
                (
                    p.clone(),
                    wt,
                    Some(s.adapter_session.clone()).filter(|a| !a.is_empty()),
                )
            })
        }
        // A New Project chat works in its own scratch directory; the project whose agent
        // settings it borrows is MASON's own, or the first registered.
        None if s.kind == crate::newproject::KIND => crate::newproject::host_project(d).map(|p| {
            let wt = crate::newproject::draft_dir(d, id);
            (
                p,
                wt,
                Some(s.adapter_session.clone()).filter(|a| !a.is_empty()),
            )
        }),
        // A planning session reads the new repository itself and changes nothing in it; like
        // the design chat it borrows the agent settings of MASON's own (or the first) project.
        None if s.kind == crate::newproject_plan::KIND => {
            let repo = s
                .project
                .and_then(|p| d.project(ProjectId(p)))
                .map(|p| p.path.clone());
            crate::newproject::host_project(d).zip(repo).map(|(p, wt)| {
                (
                    p,
                    wt,
                    Some(s.adapter_session.clone()).filter(|a| !a.is_empty()),
                )
            })
        }
        None => crate::setup_session::of(&s.kind).and_then(|setup| {
            crate::setup_session::project_of(d, s).map(|p| {
                let wt = crate::setup_session::checkout(d, setup, id, &p);
                (
                    p,
                    wt,
                    Some(s.adapter_session.clone()).filter(|a| !a.is_empty()),
                )
            })
        }),
    }
}

mod handoff;
pub use handoff::{handoff, STEP_RUNNING};

/// One turn: the adapter's events become stored messages, in order.
fn turn(d: &Arc<Daemon>, id: u64, text: &str, newest: u64) -> Option<String> {
    let mut rec = Rec::new(id, newest);
    let say = |t: &str| notice(d, id, t, "failed", newest);
    let Ok(Some(s)) = d.store.owner_session(id) else {
        return None;
    };
    let task = s.task.map(TaskId);
    let found = target(d, &s, newest);
    let Some((project, wt, before)) = found else {
        say("the task or its project is gone");
        return None;
    };
    let provider = provider_of(d, &s.account, &project);
    let acct = d.accounts.iter().find(|a| a.name == s.account);
    let adapter = if acct.is_some() {
        crate::jobs::adapter_for_account(d, &project, &wt, &s.account, provider)
    } else {
        crate::jobs::adapter_for(d, &project, &wt)
    };
    let provider_name = crate::adapter_registry::desc(provider).name;
    // A steps chat: the agent advises, and its one tool stores revised steps.
    let steps_chat = s.kind == crate::ownersteps::KIND;
    let setup_chat = crate::setup_session::of(&s.kind);
    let review_chat = s.kind == crate::reviewchat::KIND;
    let new_project_chat = s.kind == crate::newproject::KIND;
    let plan_chat = s.kind == crate::newproject_plan::KIND;
    let help_chat = s.kind == crate::owneraction_help::KIND;
    let owner_help = s.kind == KIND_TASK && crate::ownersteps::help_target(d, id).is_some();
    let mut owned_text = text.to_string();
    let contract = if new_project_chat {
        // Every fresh adapter session needs the instructions, not only the first of the chat.
        if before.is_none() {
            owned_text = format!(
                "{}\n\n# The owner writes\n{text}",
                crate::newproject::seed(d, id)
            );
        }
        // Every message of the owner carries the setup steps with their states and last checks.
        let steps = crate::newproject_steps::context(d, id);
        if !steps.is_empty() {
            owned_text = format!("{owned_text}\n\n{steps}");
        }
        let tasks = crate::newproject_tasks::context(d, id);
        if !tasks.is_empty() {
            owned_text = format!("{owned_text}\n\n{tasks}");
        }
        crate::newproject::contract(d, id, s.turns)
    } else if plan_chat {
        // Every fresh adapter session of the planning chat starts from the seed, never from the
        // design conversation.
        if before.is_none() {
            owned_text = format!(
                "{}\n\n# The owner writes\n{text}",
                crate::newproject_plan::seed(d, id)
            );
        }
        crate::newproject_plan::contract(d, id, s.turns)
    } else if let Some(setup) = setup_chat {
        if s.adapter_session.is_empty() && s.turns == 0 {
            owned_text = format!(
                "{}\n\n# The owner writes\n{text}",
                (setup.seed)(d, &project)
            );
        }
        crate::setup_session::contract(d, setup, id, s.turns)
    } else if steps_chat {
        if s.adapter_session.is_empty() {
            if let Some(seed) = crate::ownersteps::seed_for_session(d, id) {
                owned_text = format!("{seed}\n\n# The owner writes\n{text}");
            }
        }
        steps_contract(d, id, s.turns)
    } else if owner_help {
        if s.adapter_session.is_empty() {
            if let Some(seed) = crate::ownersteps::help_seed(d, id) {
                owned_text = format!("{seed}\n\n# The owner writes\n{text}");
            }
        }
        help_contract(d, id, s.turns)
    } else if help_chat {
        if s.adapter_session.is_empty() {
            if let Some(seed) = crate::owneraction_help::seed_for_session(d, id) {
                owned_text = format!("{seed}\n\n# The owner writes\n{text}");
            }
        }
        crate::owneraction_help::contract(d, id, s.turns)
    } else if review_chat {
        review_contract(d, id, s.turns)
    } else if s.kind == KIND_PROBLEM {
        // The seed rows the agent has not been sent: all of them to a fresh adapter session.
        let unseen: Vec<String> = problem_seeds(d, id)
            .into_iter()
            .filter(|(_, m)| s.adapter_session.is_empty() || m.id > s.seen)
            .map(|(_, m)| m.text)
            .collect();
        if !unseen.is_empty() {
            owned_text = format!("{}\n\n# The owner writes\n{text}", unseen.join("\n\n"));
        }
        chat_contract(d, id, s.turns)
    } else {
        chat_contract(d, id, s.turns)
    };
    // An adapter session that has not heard the conversation is given it: a fresh one after a
    // switch of account (or of model, where the adapter cannot resume with another), or one
    // that was away while another account answered.
    let earlier: Vec<OwnerMessageRow> = d
        .store
        .owner_messages(id, 0)
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.id < newest)
        .collect();
    if before.is_none() {
        let transcript = render_transcript(&earlier, REPLAY_MAX_CHARS);
        if !transcript.is_empty() {
            let draft_text = task
                .filter(|_| !steps_chat && !help_chat && !owner_help)
                .and_then(|t| draft(d, t).ok());
            owned_text = replay_prompt(draft_text.as_deref(), &transcript, &owned_text);
        }
    } else if !s.adapter_session.is_empty() {
        let missed: Vec<OwnerMessageRow> = earlier.into_iter().filter(|m| m.id > s.seen).collect();
        let transcript = render_transcript(&missed, REPLAY_MAX_CHARS);
        if !transcript.is_empty() {
            owned_text = catch_up_prompt(&transcript, &owned_text);
        }
    }
    // A review chat's fresh adapter session is given the pipeline data after the conversation.
    if review_chat && before.is_none() {
        owned_text = format!(
            "{owned_text}\n\n{}",
            crate::reviewchat::data_block(d, now_ms())
        );
    }
    let text = owned_text.as_str();
    let mut spec = SessionSpec::new(
        if steps_chat {
            StepKind::Steps
        } else if owner_help {
            StepKind::OwnerHelp
        } else if help_chat {
            StepKind::OwnerActionHelp
        } else if let Some(setup) = setup_chat {
            setup.step
        } else if review_chat {
            StepKind::PipelineReview
        } else if new_project_chat {
            StepKind::NewProject
        } else if plan_chat {
            StepKind::NewProjectPlan
        } else {
            StepKind::Chat
        },
        text,
        &wt,
    );
    spec.model = Some(s.model.clone())
        .filter(|m| !m.is_empty())
        .or_else(|| acct.and_then(|a| a.model.clone()));
    spec.effort = Some(s.effort.clone()).filter(|e| !e.is_empty());
    spec.access = chat_access(&s.kind, &s.access);
    rec = rec.with_turn(json!({
        "account": s.account,
        "provider": provider_name,
        "model": spec.model,
    }));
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
        crate::toolerrors::record(&crate::toolerrors::owner_file(d, id), 0, &ev);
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
    // The transcript names the account that answered even when its adapter reported no figures.
    let at = rec.newest;
    if let Some(r) = rec.ensure_status(&d.store, now_ms()) {
        push(d, id, at, vec![r], true);
    }
    if let Some(c) = &contract {
        // A decision card the agent asked stays in the chat for the owner to answer there.
        if setup_chat.is_some() {
            if let Some(card) = c.state().asked {
                let text = crate::setup_session::card_text(&card);
                let meta = json!({"what": "card", "card": card});
                let at = now_ms();
                if let Ok(mid) = d.store.add_owner_message_kind(
                    id,
                    "agent",
                    "notice",
                    &text,
                    &meta.to_string(),
                    at,
                ) {
                    push(
                        d,
                        id,
                        mid.saturating_sub(1),
                        vec![row(mid, "agent", "notice", &text, &meta, at)],
                        true,
                    );
                }
            }
        }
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
        } else if is_chat_tool(tool) {
            chat_tool(&d, id, tool, args)
        } else {
            Err(format!("{tool} is not available in a steps chat"))
        }
    }));
    crate::ownersteps::attach_hosts(&contract, d);
    contract
        .serve_session(
            d,
            &d.cfg.sockets_dir().join(format!("steps{id}x{turns}.sock")),
        )
        .ok()?;
    Some(contract)
}

/// The contract an option's help chat talks to (task 2514): as a steps chat's, `revise_steps`
/// stores a new version of the steps.
fn help_contract(
    d: &Arc<Daemon>,
    id: u64,
    turns: u32,
) -> Option<mason_adapter_api::ContractHandle> {
    use mason_adapter_api::contract::NoChecks;
    let contract = mason_adapter_api::ContractHandle::new(StepKind::OwnerHelp, Box::new(NoChecks));
    let weak = Arc::downgrade(d);
    contract.set_on_state(Arc::new(move |tool, args| {
        let d = weak.upgrade().ok_or("MASON is shutting down")?;
        if tool == "revise_steps" {
            crate::ownersteps::revise(&d, id, args)
        } else if is_chat_tool(tool) {
            chat_tool(&d, id, tool, args)
        } else {
            Err(format!("{tool} is not available in a help chat"))
        }
    }));
    crate::ownersteps::attach_hosts(&contract, d);
    contract
        .serve_session(
            d,
            &d.cfg.sockets_dir().join(format!("help{id}x{turns}.sock")),
        )
        .ok()?;
    Some(contract)
}

/// The contract a review chat's agent talks to: `file_review_tickets` files the approved tickets.
/// `None` if its socket could not be made.
fn review_contract(
    d: &Arc<Daemon>,
    id: u64,
    turns: u32,
) -> Option<mason_adapter_api::ContractHandle> {
    use mason_adapter_api::contract::NoChecks;
    let contract =
        mason_adapter_api::ContractHandle::new(StepKind::PipelineReview, Box::new(NoChecks));
    let weak = Arc::downgrade(d);
    contract.set_on_state(Arc::new(move |tool, args| {
        let d = weak.upgrade().ok_or("MASON is shutting down")?;
        if tool == "file_review_tickets" {
            crate::reviewchat::file_tickets(&d, id, args)
        } else if is_chat_tool(tool) {
            chat_tool(&d, id, tool, args)
        } else {
            Err(format!("{tool} is not available in a review chat"))
        }
    }));
    contract
        .serve_session(
            d,
            &d.cfg.sockets_dir().join(format!("review{id}x{turns}.sock")),
        )
        .ok()?;
    Some(contract)
}

/// The contract a task chat's agent talks to: only the tools every owner chat has,
/// `offer_choices` and `suggest_reply`. `None` if its socket could not be made.
fn chat_contract(
    d: &Arc<Daemon>,
    id: u64,
    turns: u32,
) -> Option<mason_adapter_api::ContractHandle> {
    use mason_adapter_api::contract::NoChecks;
    let contract = mason_adapter_api::ContractHandle::new(StepKind::Chat, Box::new(NoChecks));
    let weak = Arc::downgrade(d);
    contract.set_on_state(Arc::new(move |tool, args| {
        let d = weak.upgrade().ok_or("MASON is shutting down")?;
        chat_tool(&d, id, tool, args)
    }));
    contract
        .serve_session(
            d,
            &d.cfg.sockets_dir().join(format!("chat{id}x{turns}.sock")),
        )
        .ok()?;
    Some(contract)
}

/// Whether `tool` is one every owner chat has (`offer_choices`, `suggest_reply`).
pub(crate) fn is_chat_tool(tool: &str) -> bool {
    mason_adapter_api::contract::CHAT_TOOLS.contains(&tool)
}

/// The row a choice tool stores: `(kind, text, meta)`. `choices` text is the question and the
/// numbered options, so a client that does not know the kind still shows something readable.
pub fn chat_tool_row(tool: &str, args: &Value) -> Result<(&'static str, String, Value), String> {
    match tool {
        "offer_choices" => {
            let question = args["question"].as_str().unwrap_or("").trim().to_string();
            let rec = args["recommended"].as_u64().unwrap_or(0);
            let options: Vec<Value> = args["options"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|o| {
                    let mut v = json!({"label": o["label"].as_str().unwrap_or("").trim()});
                    if let Some(dt) = o["detail"]
                        .as_str()
                        .map(str::trim)
                        .filter(|x| !x.is_empty())
                    {
                        v["detail"] = json!(dt);
                    }
                    v
                })
                .collect();
            let mut text = question.clone();
            for (i, o) in options.iter().enumerate() {
                text.push_str(&format!(
                    "\n{}. {}{}",
                    i + 1,
                    o["label"].as_str().unwrap_or(""),
                    if rec == i as u64 {
                        " (recommended)"
                    } else {
                        ""
                    }
                ));
            }
            let meta = json!({
                "question": question,
                "options": options,
                "recommended": rec,
                "multi_select": args["multi_select"].as_bool().unwrap_or(false),
            });
            Ok(("choices", text, meta))
        }
        "suggest_reply" => {
            let text = args["text"].as_str().unwrap_or("").trim().to_string();
            Ok(("suggestion", text.clone(), json!({"text": text})))
        }
        other => Err(format!("{other} is not a chat tool")),
    }
}

/// The shared handler of `offer_choices` and `suggest_reply` in every owner chat: the row is
/// stored and pushed like every other. The contract has validated the arguments.
pub(crate) fn chat_tool(d: &Daemon, id: u64, tool: &str, args: &Value) -> Result<String, String> {
    let (kind, text, meta) = chat_tool_row(tool, args)?;
    let at = now_ms();
    let mid = d
        .store
        .add_owner_message_kind(id, "agent", kind, &text, &meta.to_string(), at)
        .map_err(|e| e.to_string())?;
    push(
        d,
        id,
        mid.saturating_sub(1),
        vec![row(mid, "agent", kind, &text, &meta, at)],
        true,
    );
    d.poke();
    Ok(if kind == "choices" {
        "shown to the owner as a card below your message. Finish your reply; the owner's choice \
         arrives as their next message."
            .into()
    } else {
        "offered to the owner as their likely reply.".into()
    })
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
    let row = d
        .store
        .owner_session(id)
        .map_err(|e| e.to_string())?
        .ok_or("no such session")?;
    d.store
        .set_owner_session_state(id, "ended", now_ms())
        .map_err(|e| e.to_string())?;
    crate::health::remove_checkout(d, id);
    crate::setup_session::remove_checkout(d, id);
    crate::owneraction_help::remove_checkout(d, id);
    crate::newproject::remove_scratch(d, id);
    if row.kind == crate::newproject_plan::KIND && row.state != "ended" {
        crate::newproject_plan::on_end(d, id);
    }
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
    let project = project_of(d, s)?;
    let provider = provider_of(d, &s.account, &project);
    let (_, caps) = crate::jobs::provider_caps_of(provider);
    Some(json!({
        "provider": crate::adapter_registry::desc(provider).name,
        "caps": caps_json(&caps),
    }))
}

pub fn caps_json(c: &AgentCaps) -> Value {
    json!({"text_deltas": c.text_deltas, "resume": c.resume, "plan_reports": c.plan_reports,
           "read_only": c.read_only_mode, "model_on_resume": c.model_on_resume,
           "effort_levels": c.effort_levels, "models": c.models})
}

pub fn session_json(s: &OwnerSessionRow) -> Value {
    json!({
        "id": s.id,
        "task": s.task,
        "project": s.project,
        "kind": s.kind,
        "account": s.account,
        "model": s.model,
        "effort": s.effort,
        "access": s.access,
        "opened_by": s.opened_by,
        "opened_ms": s.opened_ms,
        "last_activity_ms": s.last_ms,
        "ended_ms": s.ended_ms,
        "turns": s.turns,
        "state": if s.handoff().is_some() { "handed_off" } else { &s.state },
        "working": s.state == "working",
        "handoff": s.handoff().map(|(app, at_ms)| json!({"app": app, "at_ms": at_ms})),
    })
}

/// [`session_json`] with the account's provider.
pub fn session_json_in(d: &Daemon, s: &OwnerSessionRow) -> Value {
    let mut v = session_json(s);
    v["provider"] = d
        .accounts
        .iter()
        .find(|a| a.name == s.account)
        .map_or(Value::Null, |a| {
            json!(crate::adapter_registry::desc(a.adapter).name)
        });
    v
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
    fn a_release_setup_chat_starts_with_no_read_only_mode_so_it_can_file_tasks() {
        let setup = crate::release_setup::KIND;
        assert_eq!(chat_access(setup, "read_only"), None);
        assert_eq!(chat_access(setup, ""), None);
        assert_eq!(chat_access(crate::ci_setup::KIND, "read_only"), None);
        assert_eq!(chat_access(crate::reviewchat::KIND, ""), None);
        assert_eq!(chat_access(crate::ownersteps::KIND, ""), None);
        assert_eq!(chat_access(crate::owneraction_help::KIND, "write"), None);
        assert_eq!(chat_access("chat", ""), Some(Access::ReadOnly));
        assert_eq!(chat_access("chat", "write"), Some(Access::Write));
    }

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

    fn msg(id: u64, kind: &str, text: &str) -> OwnerMessageRow {
        row(
            id,
            if kind == "owner" { "owner" } else { "agent" },
            kind,
            text,
            &json!({}),
            id,
        )
    }

    #[test]
    fn the_transcript_keeps_messages_whole_tools_to_a_line_and_leaves_out_figures() {
        let rows = vec![
            msg(1, "owner", "Why is\nit red?"),
            msg(2, "status", "claude-x · 5 tokens"),
            msg(3, "tool", "Read:   src/a.rs\n  lines 1-9"),
            msg(4, "agent", "Because of line 4.\nSee the diff."),
        ];
        let t = render_transcript(&rows, REPLAY_MAX_CHARS);
        assert_eq!(
            t,
            "Owner: Why is\nit red?\n(tool) Read: src/a.rs lines 1-9\n\
             Agent: Because of line 4.\nSee the diff.\n"
        );
        // Nothing the owner or the agent said: nothing to replay.
        assert_eq!(render_transcript(&rows[1..3], REPLAY_MAX_CHARS), "");
    }

    #[test]
    fn the_transcript_renders_a_question_card_and_leaves_out_a_suggested_reply() {
        let args = json!({"question": "Which  way?", "recommended": 1, "options": [
            {"label": "Left"}, {"label": "Right", "detail": "shorter"}]});
        let (kind, text, meta) = chat_tool_row("offer_choices", &args).unwrap();
        assert_eq!(kind, "choices");
        assert_eq!(text, "Which  way?\n1. Left\n2. Right (recommended)");
        assert_eq!(meta["recommended"], 1);
        assert_eq!(meta["multi_select"], false);
        assert_eq!(meta["options"][1]["detail"], "shorter");
        let card = row(2, "agent", kind, &text, &meta, 2);
        let (skind, stext, smeta) =
            chat_tool_row("suggest_reply", &json!({"text": "Right"})).unwrap();
        assert_eq!((skind, stext.as_str()), ("suggestion", "Right"));
        let suggestion = row(3, "agent", skind, &stext, &smeta, 3);
        let rows = vec![msg(1, "agent", "Shall I?"), card, suggestion];
        assert_eq!(
            render_transcript(&rows, REPLAY_MAX_CHARS),
            "Agent: Shall I?\n(offered choices) Which way?: 1. Left 2. Right (recommended)\n"
        );
    }

    #[test]
    fn the_replay_bound_cuts_from_the_oldest_end_and_says_so() {
        let rows: Vec<OwnerMessageRow> = (1..=10)
            .map(|i| msg(i, "owner", &format!("message {i:02} {}", "x".repeat(80))))
            .collect();
        // Each line is "Owner: message NN " + 80 x + newline = 99 characters.
        let t = render_transcript(&rows, 300);
        assert!(t.starts_with("[The 7 oldest of 10 lines were cut"), "{t}");
        assert!(t.contains("bounded to 300 characters"), "{t}");
        assert!(
            !t.contains("message 01") && !t.contains("message 07"),
            "{t}"
        );
        assert!(t.contains("message 08") && t.contains("message 10"), "{t}");
        // Within the bound nothing is cut and nothing is said.
        let t = render_transcript(&rows, REPLAY_MAX_CHARS);
        assert!(!t.contains("were cut") && t.contains("message 01"), "{t}");
        // One message over the bound alone keeps its end.
        let big = vec![msg(1, "owner", &"y".repeat(500))];
        let t = render_transcript(&big, 100);
        assert!(t.starts_with("[cut] ") && t.chars().count() < 120, "{t}");
    }

    #[test]
    fn a_replay_prompt_leads_with_the_draft_and_ends_with_the_new_message() {
        let p = replay_prompt(
            Some("I want to talk about task #7."),
            "Owner: hi\n",
            "and now?",
        );
        assert!(p.contains("# How the conversation began\nI want to talk about task #7."));
        assert!(p.contains("# The conversation so far\nOwner: hi\n"));
        assert!(p.ends_with("# The owner writes\nand now?"));
        assert!(!replay_prompt(None, "Owner: hi\n", "x").contains("How the conversation began"));
    }

    fn codex_caps() -> mason_adapter_api::AgentCaps {
        let info = |slug: &str, offered: bool, efforts: &[&str]| mason_adapter_api::ModelInfo {
            slug: slug.into(),
            display_name: slug.to_uppercase(),
            offered,
            efforts: efforts.iter().map(|e| e.to_string()).collect(),
            default_effort: Some("low".into()),
            ..Default::default()
        };
        mason_adapter_api::AgentCaps {
            model_efforts: vec![
                info("gpt-a", true, &["low", "max", "ultra"]),
                info("gpt-luna", true, &["low", "max"]),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn choices_list_codex_models_and_their_efforts() {
        let j = model_efforts_json(&codex_caps());
        assert_eq!(j["gpt-a"]["efforts"], json!(["low", "max", "ultra"]));
        assert_eq!(j["gpt-luna"]["default_effort"], json!("low"));
        assert_eq!(j["gpt-luna"]["display_name"], json!("GPT-LUNA"));
        assert_eq!(j["gpt-a"]["offered"], json!(true));
        assert_eq!(
            model_efforts_json(&mason_adapter_api::AgentCaps::default()),
            json!({})
        );
    }

    #[test]
    fn an_effort_the_chosen_codex_model_lacks_is_refused() {
        let caps = codex_caps();
        let e = model_lacks_effort(&caps, "gpt-luna", "ultra").unwrap();
        assert!(e.contains("gpt-luna") && e.contains("low, max"), "{e}");
        assert!(model_lacks_effort(&caps, "gpt-a", "ultra").is_none());
        // A model the catalogue does not know is not refused here.
        assert!(model_lacks_effort(&caps, "other", "ultra").is_none());
        assert!(model_lacks_effort(&caps, "", "ultra").is_none());
    }
}
