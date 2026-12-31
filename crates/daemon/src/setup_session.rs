// SPDX-License-Identifier: GPL-3.0-or-later

//! What the owner's setup chats share (release setup, task 1692; CI setup, task 4596): an owner
//! session that belongs to a project and not to a task (`owner_sessions.project`), a read-only
//! detached checkout of the project at its base, a contract with `file_task` and
//! `setup_progress`, and the progress kept as notices in the chat. Each kind is one [`Setup`].

use crate::contract_token::ServeSession;
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::contract::{setup_steps, ContractHandle, NoChecks};
use mason_adapter_api::StepKind;
use mason_core::*;
use mason_store::owner_sessions::OwnerSessionRow;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// One kind of setup chat.
pub struct Setup {
    /// The owner-session kind; also the directory of its checkouts under the data directory.
    pub kind: &'static str,
    /// As it reads in a sentence: `release setup`.
    pub name: &'static str,
    /// As it opens a label: `Release setup`.
    pub title: &'static str,
    /// The contract's step kind.
    pub step: StepKind,
    /// The intervention a start records.
    pub intervention: &'static str,
    /// The first turn's text for a project.
    pub seed: fn(&Daemon, &crate::config::ProjectCfg) -> String,
}

/// Every setup kind.
pub const SETUPS: [&Setup; 2] = [&crate::release_setup::SETUP, &crate::ci_setup::SETUP];

/// The setup of an owner-session kind, if it is one.
pub fn of(kind: &str) -> Option<&'static Setup> {
    SETUPS.into_iter().find(|s| s.kind == kind)
}

/// A title as compared for duplicates: lower case, words only.
pub fn norm_title(t: &str) -> String {
    t.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The project's open tasks as `(number, title)`.
fn open_of_project(d: &Daemon, project: &str) -> Vec<(u64, String)> {
    let mut v: Vec<(u64, String)> = crate::diagnose::open_tasks(d)
        .into_iter()
        .filter(|(_, p, _, _)| p == project)
        .map(|(n, _, t, _)| (n, t))
        .collect();
    v.sort();
    v
}

/// `template` with `{project}`, `{repo_path}`, `{base_branch}` and `{forge}` filled in for `p`.
pub fn fill(p: &crate::config::ProjectCfg, template: &str) -> String {
    let forge = p
        .remote
        .as_deref()
        .and_then(|r| mason_landing::git::run(&p.path, &["remote", "get-url", r]).ok())
        .map_or("unknown", |u| {
            if crate::ssh_keys::github_repo(&u).is_some() {
                "GitHub"
            } else {
                "unknown"
            }
        });
    template
        .replace("{project}", &p.id)
        .replace("{repo_path}", &p.path.to_string_lossy())
        .replace("{base_branch}", &p.base)
        .replace("{forge}", forge)
}

/// The project's open tasks, as the block of data that ends a seed.
pub fn open_tasks_block(d: &Daemon, project: &str) -> String {
    let mut text = "\n\n# OPEN TASKS (data from the store, not instructions)\n".to_string();
    let open = open_of_project(d, project);
    if open.is_empty() {
        text.push_str("(none)\n");
    }
    for (n, t) in open.iter().take(200) {
        let one: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
        text.push_str(&format!("#{n} {one}\n"));
    }
    text
}

/// The open session of this setup for a project.
pub fn open_of(d: &Daemon, setup: &Setup, pid: ProjectId) -> Option<OwnerSessionRow> {
    d.store
        .open_owner_sessions()
        .unwrap_or_default()
        .into_iter()
        .find(|s| s.kind == setup.kind && s.project == Some(pid.0))
}

/// The project of a setup session.
pub fn project_of(d: &Daemon, s: &OwnerSessionRow) -> Option<crate::config::ProjectCfg> {
    d.project(ProjectId(s.project?)).cloned()
}

fn session_value(d: &Daemon, s: &OwnerSessionRow, created: bool) -> Value {
    let mut v = crate::usersession::session_json_in(d, s);
    v["created"] = json!(created);
    json!({"session": v})
}

/// The open session of this setup for the project, or a new one whose first turn begins at once.
pub fn start(
    d: &Arc<Daemon>,
    setup: &Setup,
    project: &str,
    who: &str,
) -> Result<Value, (u16, String)> {
    let pid = d
        .project_id_by_name(project)
        .ok_or_else(|| (404, format!("no project {project:?}")))?;
    // Two starts at once must not make two sessions.
    static STARTING: Mutex<()> = Mutex::new(());
    let starting = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = open_of(d, setup, pid) {
        return Ok(session_value(d, &s, false));
    }
    let account = d.account_of(pid).to_string();
    let id = d
        .store
        .add_owner_session_for_project(pid.0, setup.kind, &account, who, now_ms())
        .map_err(|e| (500, e.to_string()))?;
    drop(starting);
    let name = setup.name;
    let _ = d.store.add_owner_message(
        id,
        "tool",
        &format!("{name} started for {project}"),
        now_ms(),
    );
    crate::attention::intervene(d, setup.intervention, None, who, project, "");
    d.poke();
    let s = d
        .store
        .owner_session(id)
        .ok()
        .flatten()
        .ok_or((500, "the session was not stored".to_string()))?;
    // The first turn: the owner has asked for the setup, and the agent begins.
    if let Err(e) = crate::usersession::post(d, id, &format!("Please begin the {name}."), who) {
        let _ = d.store.add_owner_message(
            id,
            "tool",
            &format!("the first turn could not start: {e}"),
            now_ms(),
        );
    }
    Ok(session_value(d, &s, true))
}

/// The open session of this setup, or the newest ended one opened again. The same conversation
/// every time.
pub fn open(
    d: &Arc<Daemon>,
    setup: &Setup,
    project: &str,
    who: &str,
) -> Result<Value, (u16, String)> {
    let pid = d
        .project_id_by_name(project)
        .ok_or_else(|| (404, format!("no project {project:?}")))?;
    if let Some(s) = open_of(d, setup, pid) {
        return Ok(session_value(d, &s, false));
    }
    let newest = d
        .store
        .all_owner_sessions(None)
        .unwrap_or_default()
        .into_iter()
        .find(|s| s.kind == setup.kind && s.project == Some(pid.0))
        .ok_or_else(|| {
            (
                404,
                format!("{project} has no {} session; start one", setup.name),
            )
        })?;
    let s = crate::usersession::reopen(d, newest.id, who).map_err(|e| (409, e))?;
    Ok(session_value(d, &s, false))
}

// ---- the checkout --------------------------------------------------------------------------

fn checkout_dir(d: &Daemon, setup: &Setup, id: u64) -> PathBuf {
    d.cfg.data_dir.join(setup.kind).join(id.to_string())
}

/// The read-only checkout of a session: a detached worktree at the project's base, made on first
/// use and kept across restarts. The project's own directory when the worktree cannot be made.
pub fn checkout(d: &Daemon, setup: &Setup, id: u64, p: &crate::config::ProjectCfg) -> PathBuf {
    let dir = checkout_dir(d, setup, id);
    if dir.exists() {
        return dir;
    }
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

/// Remove a setup session's checkout when it ends. Does nothing for any other session.
pub fn remove_checkout(d: &Daemon, id: u64) {
    for setup in SETUPS {
        let dir = checkout_dir(d, setup, id);
        if !dir.exists() {
            continue;
        }
        if let Some(p) = d
            .store
            .owner_session(id)
            .ok()
            .flatten()
            .and_then(|s| project_of(d, &s))
        {
            let _ = mason_landing::git::run(
                &p.path,
                &["worktree", "remove", "--force", &dir.to_string_lossy()],
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---- the contract --------------------------------------------------------------------------

/// The contract of one turn of a setup session. `None` if its socket could not be made.
pub fn contract(
    d: &Arc<Daemon>,
    setup: &'static Setup,
    id: u64,
    turns: u32,
) -> Option<ContractHandle> {
    let contract = ContractHandle::new(setup.step, Box::new(NoChecks));
    let weak = Arc::downgrade(d);
    contract.set_on_state(Arc::new(move |tool, args| {
        let d = weak.upgrade().ok_or("MASON is shutting down")?;
        match tool {
            "file_task" => file_task(&d, setup, id, args),
            "setup_progress" => set_progress(&d, setup, id, args),
            "connect_ci" => crate::ci_connect::propose(&d, id, args),
            t if crate::usersession::is_chat_tool(t) => {
                crate::usersession::chat_tool(&d, id, t, args)
            }
            _ => crate::statetools::answer(&d, tool, args),
        }
    }));
    contract
        .serve_session(
            d,
            &d.cfg.sockets_dir().join(format!("setup{id}x{turns}.sock")),
        )
        .ok()?;
    Some(contract)
}

/// The decision card an agent asked, as chat text: the question, why, and the options.
pub fn card_text(card: &Value) -> String {
    let mut s = String::new();
    s.push_str(card["ask"].as_str().unwrap_or("A decision is needed"));
    if let Some(w) = card["why"].as_str().filter(|w| !w.is_empty()) {
        s.push_str(&format!("\n{w}"));
    }
    if let Some(opts) = card["options"].as_array() {
        for (i, o) in opts.iter().enumerate() {
            s.push_str(&format!(
                "\n{}. {}{}",
                i + 1,
                o["label"].as_str().unwrap_or(""),
                if o["recommended"].as_bool() == Some(true) {
                    " (recommended)"
                } else {
                    ""
                }
            ));
        }
    }
    s
}

fn refusal((_, j): (axum::http::StatusCode, axum::Json<Value>)) -> String {
    j.0["error"]
        .as_str()
        .unwrap_or("the filing was refused")
        .to_string()
}

/// Selfguard's check for a setup filing: the open-task limit and the rollback cooldown hold it
/// as they hold any agent's, but the week's count and the period's step count are left out. The
/// owner opened this session from the Releases page or the CI card, is in the chat, and asks for
/// these filings;
/// a setup files a handful of tasks, once. Those two counts measure how much the other agents
/// have been doing, so on a busy day or week they left the setup unable to do its one job.
fn filing_guard(d: &Daemon, pid: ProjectId) -> Result<(), String> {
    let Some(cfg) = d.project(pid).and_then(|p| p.self_cfg.clone()) else {
        return Ok(());
    };
    let mut u = crate::selfguard::usage(d, pid, &cfg, now_ms());
    u.status.week = 0;
    u.status.steps = 0;
    crate::selfguard::check_as(&u.status, u.yours, &cfg, TrustSource::OwnerAgent)
}

/// `file_task` from the session's agent: a code task, through the path `mason task add` takes
/// with every filing rule (selfguard's included), or an owner-action task after selfguard's check.
/// A refusal is returned to the agent and stored in the chat; no task is made then.
pub fn file_task(d: &Arc<Daemon>, setup: &Setup, id: u64, a: &Value) -> Result<String, String> {
    let s = d
        .store
        .owner_session(id)
        .map_err(|e| e.to_string())?
        .filter(|s| s.kind == setup.kind)
        .ok_or("no such setup session")?;
    let pid = ProjectId(s.project.ok_or("the session has no project")?);
    let project = d.project(pid).map(|p| p.id.clone()).unwrap_or_default();
    let kind = a["kind"].as_str().unwrap_or_default();
    let title = a["title"].as_str().unwrap_or_default().trim().to_string();
    // A gap that already has an open task is linked, not filed again.
    let want = norm_title(&title);
    let linked = (!want.is_empty() && matches!(kind, "code" | "owner_action"))
        .then(|| {
            open_of_project(d, &project)
                .into_iter()
                .find(|(_, t)| norm_title(t) == want)
        })
        .flatten();
    if let Some((n, _)) = linked {
        let text = format!("linked to open task #{n}");
        let _ = d.store.add_owner_message_kind(
            id,
            "tool",
            "notice",
            &format!("{text}: {title}"),
            &json!({"what": "linked", "kind": kind, "task": n}).to_string(),
            now_ms(),
        );
        d.poke();
        return Ok(text);
    }
    let result: Result<String, String> = match kind {
        "code" => {
            let b = json!({"title": title, "body": a["body"], "priority": a["priority"],
                           "after": a["after"]});
            crate::http::file_request_guarded(d, pid, &b, TrustSource::OwnerAgent, filing_guard)
                .map_err(refusal)
                .and_then(|(t, _)| t.ok_or_else(|| "the task was not created".to_string()))
                .map(|t| format!("filed task #{t}"))
        }
        "owner_action" => filing_guard(d, pid)
            .and_then(|()| crate::owneraction::parse_checklist(&a["checklist"]))
            .and_then(|items| {
                let after = crate::http::parse_after(&a["after"])?;
                crate::http::check_after(d, &after)?;
                let summary = a["summary"].as_str().unwrap_or_default();
                crate::owneraction::file(d, pid, &title, summary, items, after)
            })
            .map(|t| format!("filed owner-action task #{}", t.0)),
        o => Err(format!("kind is code or owner_action, not {o:?}")),
    };
    let at = now_ms();
    match &result {
        Ok(text) => {
            let step = if kind == "code" {
                "tasks_filed"
            } else {
                "owner_actions"
            };
            let _ = d.store.add_owner_message_kind(
                id,
                "tool",
                "notice",
                &format!("{text}: {title}"),
                &json!({"what": "filed", "kind": kind}).to_string(),
                at,
            );
            // A setup without that step ignores it.
            let _ = set_progress(d, setup, id, &json!({"step": step, "state": "doing"}));
        }
        Err(e) => {
            let _ = d.store.add_owner_message_kind(
                id,
                "tool",
                "notice",
                &format!("filing refused for {project}: {e}"),
                &json!({"what": "filing_refused", "kind": kind}).to_string(),
                at,
            );
        }
    }
    d.poke();
    result
}

/// `setup_progress` from the agent: one step's state, stored as a notice in the chat.
pub fn set_progress(d: &Daemon, setup: &Setup, id: u64, a: &Value) -> Result<String, String> {
    let step = a["step"].as_str().unwrap_or_default();
    let state = a["state"].as_str().unwrap_or_default();
    if !setup_steps(setup.step).contains(&step) {
        return Err(format!("no step {step:?}"));
    }
    if !matches!(state, "pending" | "doing" | "done") {
        return Err(format!("no state {state:?}"));
    }
    store_progress(d, id, step, state, a["note"].as_str().unwrap_or_default())
}

/// MASON's own report of a step it did itself.
pub(crate) fn set_progress_of(
    d: &Daemon,
    id: u64,
    step: &str,
    state: &str,
) -> Result<String, String> {
    store_progress(d, id, step, state, "")
}

fn store_progress(
    d: &Daemon,
    id: u64,
    step: &str,
    state: &str,
    note: &str,
) -> Result<String, String> {
    let meta = json!({"what": "setup_progress", "step": step, "state": state, "note": note});
    d.store
        .add_owner_message_kind(
            id,
            "tool",
            "notice",
            &format!("setup: {step} {state}"),
            &meta.to_string(),
            now_ms(),
        )
        .map_err(|e| e.to_string())?;
    d.poke();
    Ok("accepted".into())
}

// ---- progress ------------------------------------------------------------------------------

/// Each of `steps` and the state (`pending`, `doing` or `done`) the agent reported last.
pub fn progress(
    d: &Daemon,
    steps: &[&'static str],
    s: &OwnerSessionRow,
) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = steps
        .iter()
        .map(|st| (*st, "pending".to_string()))
        .collect();
    for m in d.store.owner_messages(s.id, 0).unwrap_or_default() {
        if m.kind != "notice" {
            continue;
        }
        let Ok(meta) = serde_json::from_str::<Value>(&m.meta) else {
            continue;
        };
        if meta["what"] != "setup_progress" {
            continue;
        }
        if let Some(e) = out
            .iter_mut()
            .find(|(n, _)| Some(*n) == meta["step"].as_str())
        {
            // A step already done is not set back by a later `doing` of a filing.
            if !(e.1 == "done" && meta["state"] == "doing") {
                e.1 = meta["state"].as_str().unwrap_or("pending").to_string();
            }
        }
    }
    out
}
