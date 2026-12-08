// SPDX-License-Identifier: GPL-3.0-or-later

//! The release-setup session (task 1692, releases series, decision 1878): the owner's chat with an
//! agent that sets up releases for a project that has none.
//!
//! It is an owner session of kind `release-setup` that belongs to a project and not to a task
//! (`owner_sessions.project`). The daemon keeps it: the owner opens it, leaves and comes back,
//! and it survives a restart (`usersession::on_start` marks a turn in flight as interrupted and
//! nothing else). It ends only when the owner ends it or it has been idle for `[sessions]
//! idle_end_h` hours, like every owner session, so the owner can ask it for help when a build
//! breaks long after the setup.
//!
//! The agent works in a read-only detached checkout of the project at its base. Its contract
//! (`StepKind::ReleaseSetup`) offers `ask` (a decision card, kept in the chat), `file_task` (a
//! code task, or an owner-action task, through the path `mason task add` uses and under selfguard's
//! filing rules), `setup_progress` (the Releases card's progress) and the read-only state tools.

use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::contract::{ContractHandle, NoChecks, SETUP_STEPS};
use mason_adapter_api::StepKind;
use mason_core::*;
use mason_store::owner_sessions::OwnerSessionRow;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

/// The session kind.
pub const KIND: &str = "release-setup";

/// What the first turn is told, until the release setup instructions (#1704) replace it. The
/// placeholders are `{project}`, `{repo_path}`, `{base_branch}` and `{forge}`.
pub const SETUP_INSTRUCTIONS: &str = "You are helping the owner set up releases for the project \
`{project}`. Its repository is at `{repo_path}` (you are in a read-only checkout of it at the base \
branch `{base_branch}`), and its forge is {forge}.\n\n\
Work through these, and report each with setup_progress as you go: (1) inventory: what the project \
builds and ships, how it is built today, its versions and tags; (2) decisions: ask the owner what \
only they can decide, with the ask tool; (3) plan: write the plan in the chat; (4) tasks_filed: \
file the code tasks that make the plan real with file_task; (5) owner_actions: file an \
owner-action task for what only the owner can do, with file_task kind owner_action; (6) \
first_dry_run and (7) first_build: tell the owner to run them when the tasks have landed.\n\n\
You may read the repository and use read-only `gh`. You change no files and run no command that \
reaches the network or changes anything.";

/// The first turn's text for `project`.
pub fn seed(p: &crate::config::ProjectCfg) -> String {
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
    SETUP_INSTRUCTIONS
        .replace("{project}", &p.id)
        .replace("{repo_path}", &p.path.to_string_lossy())
        .replace("{base_branch}", &p.base)
        .replace("{forge}", forge)
}

/// The open setup session of a project.
pub fn open_of(d: &Daemon, pid: ProjectId) -> Option<OwnerSessionRow> {
    d.store
        .open_owner_sessions()
        .unwrap_or_default()
        .into_iter()
        .find(|s| s.kind == KIND && s.project == Some(pid.0))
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

/// `mason release setup start <project>`: the open setup session of the project, or a new one
/// whose first turn begins at once.
pub fn start(d: &Arc<Daemon>, project: &str, who: &str) -> Result<Value, (u16, String)> {
    let pid = d
        .project_id_by_name(project)
        .ok_or_else(|| (404, format!("no project {project:?}")))?;
    if let Some(s) = open_of(d, pid) {
        return Ok(session_value(d, &s, false));
    }
    let account = d.account_of(pid).to_string();
    let id = d
        .store
        .add_owner_session_for_project(pid.0, KIND, &account, who, now_ms())
        .map_err(|e| (500, e.to_string()))?;
    let _ = d.store.add_owner_message(
        id,
        "tool",
        &format!("release setup started for {project}"),
        now_ms(),
    );
    crate::attention::intervene(d, "release_setup_start", None, who, project, "");
    d.poke();
    let s = d
        .store
        .owner_session(id)
        .ok()
        .flatten()
        .ok_or((500, "the session was not stored".to_string()))?;
    // The first turn: the owner has asked for the setup, and the agent begins.
    if let Err(e) = crate::usersession::post(d, id, "Please begin the release setup.", who) {
        let _ = d.store.add_owner_message(
            id,
            "tool",
            &format!("the first turn could not start: {e}"),
            now_ms(),
        );
    }
    Ok(session_value(d, &s, true))
}

/// `mason release setup open <project>`: the open setup session, or the newest ended one opened
/// again. The same conversation every time.
pub fn open(d: &Arc<Daemon>, project: &str, who: &str) -> Result<Value, (u16, String)> {
    let pid = d
        .project_id_by_name(project)
        .ok_or_else(|| (404, format!("no project {project:?}")))?;
    if let Some(s) = open_of(d, pid) {
        return Ok(session_value(d, &s, false));
    }
    let newest = d
        .store
        .all_owner_sessions(None)
        .unwrap_or_default()
        .into_iter()
        .find(|s| s.kind == KIND && s.project == Some(pid.0))
        .ok_or_else(|| {
            (
                404,
                format!("{project} has no release setup session; start one"),
            )
        })?;
    let s = crate::usersession::reopen(d, newest.id, who).map_err(|e| (409, e))?;
    Ok(session_value(d, &s, false))
}

// ---- the checkout --------------------------------------------------------------------------

fn checkout_dir(d: &Daemon, id: u64) -> PathBuf {
    d.cfg.data_dir.join("release-setup").join(id.to_string())
}

/// The read-only checkout of a session: a detached worktree at the project's base, made on first
/// use and kept across restarts. The project's own directory when the worktree cannot be made.
pub fn checkout(d: &Daemon, id: u64, p: &crate::config::ProjectCfg) -> PathBuf {
    let dir = checkout_dir(d, id);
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

/// Remove a session's checkout when it ends.
pub fn remove_checkout(d: &Daemon, id: u64) {
    let dir = checkout_dir(d, id);
    if !dir.exists() {
        return;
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

// ---- the contract --------------------------------------------------------------------------

/// The contract of one turn of a setup session. `None` if its socket could not be made.
pub fn contract(d: &Arc<Daemon>, id: u64, turns: u32) -> Option<ContractHandle> {
    let contract = ContractHandle::new(StepKind::ReleaseSetup, Box::new(NoChecks));
    let weak = Arc::downgrade(d);
    contract.set_on_state(Arc::new(move |tool, args| {
        let d = weak.upgrade().ok_or("MASON is shutting down")?;
        match tool {
            "file_task" => file_task(&d, id, args),
            "setup_progress" => set_progress(&d, id, args),
            _ => crate::statetools::answer(&d, tool, args),
        }
    }));
    contract
        .serve(&d.cfg.sockets_dir().join(format!("setup{id}x{turns}.sock")))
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

/// `file_task` from the session's agent: a code task, through the path `mason task add` takes
/// with every filing rule (selfguard's included), or an owner-action task after selfguard's check.
/// A refusal is returned to the agent and stored in the chat; no task is made then.
pub fn file_task(d: &Arc<Daemon>, id: u64, a: &Value) -> Result<String, String> {
    let s = d
        .store
        .owner_session(id)
        .map_err(|e| e.to_string())?
        .filter(|s| s.kind == KIND)
        .ok_or("no such setup session")?;
    let pid = ProjectId(s.project.ok_or("the session has no project")?);
    let project = d.project(pid).map(|p| p.id.clone()).unwrap_or_default();
    let kind = a["kind"].as_str().unwrap_or_default();
    let title = a["title"].as_str().unwrap_or_default().trim().to_string();
    let result: Result<String, String> = match kind {
        "code" => {
            let b = json!({"title": title, "body": a["body"], "priority": a["priority"],
                           "after": a["after"]});
            crate::http::file_request(d, pid, &b, TrustSource::OwnerAgent)
                .map_err(refusal)
                .and_then(|(t, _)| t.ok_or_else(|| "the task was not created".to_string()))
                .map(|t| format!("filed task #{t}"))
        }
        "owner_action" => crate::selfguard::check_filing_as(d, pid, TrustSource::OwnerAgent)
            .and_then(|()| crate::owneraction::parse_checklist(&a["checklist"]))
            .and_then(|items| {
                let after = crate::http::parse_after(&a["after"])?;
                crate::http::check_after(d, &after)?;
                crate::owneraction::file(d, pid, &title, items, after)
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
            let _ = set_progress(d, id, &json!({"step": step, "state": "doing"}));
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
pub fn set_progress(d: &Arc<Daemon>, id: u64, a: &Value) -> Result<String, String> {
    let step = a["step"].as_str().unwrap_or_default();
    let state = a["state"].as_str().unwrap_or_default();
    if !SETUP_STEPS.contains(&step) {
        return Err(format!("no step {step:?}"));
    }
    if !matches!(state, "pending" | "doing" | "done") {
        return Err(format!("no state {state:?}"));
    }
    let note = a["note"].as_str().unwrap_or_default();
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

/// Each step of the setup and its state (`pending`, `doing` or `done`), in order: what the agent
/// reported last, and `first_build` from a build record made since the session opened.
pub fn progress(
    d: &Daemon,
    w: &mason_engine::World,
    s: &OwnerSessionRow,
) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = SETUP_STEPS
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
    let built = w
        .releases
        .values()
        .any(|r| s.project == Some(r.project.0) && r.created_at.0 >= s.opened_ms);
    if built {
        if let Some(e) = out.iter_mut().find(|(n, _)| *n == "first_build") {
            e.1 = "done".into();
        }
    }
    out
}

/// The progress of the open setup session of `project` (a name), if one is open.
pub fn open_progress(
    d: &Daemon,
    w: &mason_engine::World,
    project: &str,
) -> Option<(u64, Vec<(&'static str, String)>)> {
    let pid = w.projects.values().find(|p| p.name == project)?.id;
    let s = open_of(d, pid)?;
    Some((s.id, progress(d, w, &s)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_instructions_name_every_placeholder() {
        for p in ["{project}", "{repo_path}", "{base_branch}", "{forge}"] {
            assert!(SETUP_INSTRUCTIONS.contains(p), "{p}");
        }
    }

    #[test]
    fn a_card_reads_as_a_question_with_numbered_options() {
        let t = card_text(&json!({"ask": "Which?", "why": "Only you know.",
            "options": [{"label": "A", "recommended": true}, {"label": "B"}]}));
        assert_eq!(t, "Which?\nOnly you know.\n1. A (recommended)\n2. B");
    }
}
