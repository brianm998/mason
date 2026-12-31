// SPDX-License-Identifier: GPL-3.0-or-later

//! Connecting a project's CI (task 4597): the `[ci]` section of its registration, written for
//! the owner. The CI setup agent's `connect_ci` only proposes: the daemon works out the section
//! (the repository from the git remote, a token reference the registration already has), reads
//! the base branch's runs with it, and stores a card with the diff. Only the owner's own answer
//! (a message in the chat, or `mason ci setup <project> --connect`) applies it, through
//! [`crate::settings::set_project_expecting`]. A `[ci]` that is there is never replaced.

use crate::ci_setup::KIND;
use crate::config::{HostCfg, ProjectCfg};
use crate::daemon::{now_ms, Daemon};
use crate::projsettings::Caller;
use mason_adapter_api::contract::CI_SETUP_STEPS;
use mason_adapter_api::http::Curl;
use mason_adapter_api::service::ErrorKind;
use mason_adapters::github::GitHub;
use mason_core::access::{Principal, Role};
use mason_core::ProjectId;
use mason_store::owner_sessions::OwnerSessionRow;
use serde_json::{json, Map, Value};
use std::sync::{Arc, Mutex};

/// The choice that applies a proposal, and the one that drops it.
pub const CONNECT: &str = "Connect CI";
pub const NOT_NOW: &str = "Not now";

const DEFAULT_API: &str = "https://api.github.com";

/// Proposals are made and decided one at a time.
static DECIDING: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    DECIDING.lock().unwrap_or_else(|e| e.into_inner())
}

fn session(d: &Daemon, id: u64) -> Result<(OwnerSessionRow, ProjectId), String> {
    let s = d
        .store
        .owner_session(id)
        .map_err(|e| e.to_string())?
        .filter(|s| s.kind == KIND)
        .ok_or("no such CI setup session")?;
    let pid = ProjectId(s.project.ok_or("the session has no project")?);
    Ok((s, pid))
}

fn project(d: &Daemon, pid: ProjectId) -> Result<ProjectCfg, String> {
    d.project(pid)
        .cloned()
        .ok_or_else(|| "the project is gone".to_string())
}

fn registration(d: &Daemon, name: &str) -> Result<String, String> {
    let path = d
        .cfg
        .config_dir
        .join("projects")
        .join(format!("{name}.toml"));
    std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Whether the registration, as loaded or as the file stands, already has a `[ci]`.
fn has_ci(p: &ProjectCfg, text: &str) -> bool {
    p.services.ci.is_some()
        || text
            .parse::<toml_edit::DocumentMut>()
            .is_ok_and(|doc| doc.contains_key("ci"))
}

const ALREADY: &str = "[ci] is already in the project's registration; MASON never replaces it";

/// `owner/name` of the project's remote on GitHub.
fn repository(p: &ProjectCfg) -> Result<String, String> {
    let remote = p.remote.as_deref().ok_or("the project has no git remote")?;
    crate::ssh_keys::remote_url(&p.path, remote)
        .and_then(|u| crate::ssh_keys::github_repo(&u))
        .ok_or_else(|| format!("the git remote {remote:?} is not a GitHub repository"))
}

/// The registration's token reference for `repo`, with its API address and the section it is in.
fn token_for(p: &ProjectCfg, repo: &str) -> Option<(&'static str, String, String)> {
    let s = &p.services;
    let remote = s
        .remote
        .as_ref()
        .map(|r| ("[remote_runs]", &r.repo, &r.api, &r.token));
    let host = match &s.host {
        Some(HostCfg::Github {
            api, repo, token, ..
        }) => Some(("[host]", repo, api, token)),
        _ => None,
    };
    let tracker = s
        .tracker
        .as_ref()
        .filter(|t| t.plugin.is_none())
        .map(|t| ("[tracker]", &t.repo, &t.api, &t.token));
    [remote, host, tracker]
        .into_iter()
        .flatten()
        .find(|(_, r, _, token)| r.eq_ignore_ascii_case(repo) && !token.is_empty())
        .map(|(section, _, api, token)| (section, api.clone(), token.clone()))
}

/// Read the base branch's runs with what the section would hold. An error names the token by its
/// reference and never carries its value or the server's words.
fn read_runs(
    p: &ProjectCfg,
    api: &str,
    repo: &str,
    section: &str,
    token: &str,
) -> Result<usize, String> {
    let named = format!("the token `{token}` (from {section})");
    let token_ref = crate::services::token(token)?;
    token_ref
        .read()
        .map_err(|e| format!("MASON cannot use {named}: {}", e.detail))?;
    let gh = GitHub::new(Arc::new(Curl::default()), api, repo, token_ref);
    gh.base_runs(&p.base).map(|r| r.len()).map_err(|e| {
        let why = match e.kind {
            ErrorKind::Auth => "GitHub refused the token, or it may not read Actions",
            ErrorKind::NotFound => {
                "GitHub found nothing: the token cannot see the repository, or Actions is off"
            }
            ErrorKind::Invalid => "GitHub refused the request",
            ErrorKind::RateLimited { .. } => "GitHub's rate limit is used up; try again later",
            ErrorKind::Unavailable => "GitHub did not answer",
        };
        format!(
            "MASON cannot read the runs of {repo} on {} with {named}: {why}",
            p.base
        )
    })
}

/// A message in the chat from MASON itself.
fn say(d: &Daemon, id: u64, text: &str, meta: &Value) {
    store(d, id, "tool", "notice", text, meta);
}

fn store(d: &Daemon, id: u64, role: &str, kind: &str, text: &str, meta: &Value) {
    let at = now_ms();
    if let Ok(mid) = d
        .store
        .add_owner_message_kind(id, role, kind, text, &meta.to_string(), at)
    {
        let working = d
            .store
            .owner_session(id)
            .ok()
            .flatten()
            .is_some_and(|s| s.state == "working");
        crate::usersession::push(
            d,
            id,
            mid.saturating_sub(1),
            vec![crate::usersession::row(mid, role, kind, text, meta, at)],
            working,
        );
    }
    d.poke();
}

/// The `[ci]` section for the project as a `set` request, with what it was worked out from.
fn section(p: &ProjectCfg, workflow: Option<&str>) -> Result<(Map<String, Value>, String), String> {
    let repo = repository(p)?;
    let (from, api, token) = token_for(p, &repo).ok_or_else(|| {
        format!(
            "the registration has no token reference for {repo}: add one to [remote_runs], [host] \
             or [tracker], with repo = \"{repo}\" and token = \"env:NAME\" or \"file:/path\""
        )
    })?;
    read_runs(p, &api, &repo, from, &token)?;
    let mut set = Map::new();
    set.insert("ci.kind".into(), json!("github-actions"));
    set.insert("ci.repo".into(), json!(repo));
    set.insert("ci.token".into(), json!(token));
    set.insert("ci.poll_s".into(), json!(60));
    if api.trim_end_matches('/') != DEFAULT_API {
        set.insert("ci.api".into(), json!(api));
    }
    if let Some(w) = workflow {
        set.insert("ci.workflow".into(), json!(w));
    }
    Ok((set, repo))
}

/// Work out the section, check it and put the card with its diff in the chat. Writes nothing.
fn make_proposal(d: &Daemon, id: u64, workflow: Option<&str>) -> Result<String, String> {
    let (_, pid) = session(d, id)?;
    let p = project(d, pid)?;
    let text = registration(d, &p.id)?;
    if has_ci(&p, &text) {
        return Err(ALREADY.into());
    }
    let (set, repo) = section(&p, workflow)?;
    let owner = d.cfg.owner_names.first().map_or("", String::as_str);
    let preview = crate::settings::set_project_as(
        d,
        &p.id,
        &json!({"set": set, "preview": true}),
        &Caller::local(owner),
    )
    .map_err(|(_, e)| e)?;
    let diff = preview["diff"].as_str().unwrap_or_default().to_string();
    let question = format!(
        "Connect CI for {}? MASON read the runs of {repo} on {} and will add this to the \
         project's registration:\n{diff}",
        p.id, p.base
    );
    let card = format!("{question}\n1. {CONNECT} (recommended)\n2. {NOT_NOW}");
    let meta = json!({
        "question": question,
        "options": [{"label": CONNECT}, {"label": NOT_NOW}],
        "recommended": 0,
        "multi_select": false,
        "connect_ci": {
            "set": set,
            "workflow": workflow,
            "registration": crate::lan::sha256_hex(text.as_bytes()),
            "diff": diff,
        },
    });
    store(d, id, "agent", "choices", &card, &meta);
    Ok(diff)
}

/// `connect_ci` from the session's agent. A refusal is returned to the agent and shown in the
/// chat.
pub fn propose(d: &Daemon, id: u64, a: &Value) -> Result<String, String> {
    let _one = lock();
    match make_proposal(d, id, a["workflow"].as_str()) {
        Ok(diff) => Ok(format!(
            "Nothing is written yet. The owner sees a card with this diff and the choices \
             {CONNECT} and {NOT_NOW}; MASON writes it only when the owner chooses {CONNECT}. \
             Finish your reply.\n{diff}"
        )),
        Err(e) => {
            say(
                d,
                id,
                &format!("CI not connected: {e}"),
                &json!({"what": "connect_ci_refused"}),
            );
            Err(e)
        }
    }
}

/// A stored proposal.
struct Proposal {
    card: u64,
    meta: Value,
    /// A later question card was asked after it.
    covered: bool,
}

/// The newest proposal of the session, unless it has been decided.
fn pending(d: &Daemon, id: u64) -> Option<Proposal> {
    let rows = d.store.owner_messages(id, 0).ok()?;
    let meta = |t: &str| serde_json::from_str::<Value>(t).unwrap_or(Value::Null);
    let at = rows
        .iter()
        .rposition(|m| m.kind == "choices" && meta(&m.meta)["connect_ci"].is_object())?;
    let card = rows[at].id;
    let after = &rows[at + 1..];
    if after.iter().any(|m| {
        let v = meta(&m.meta);
        m.kind == "notice" && v["what"] == "connect_ci" && v["card"] == card
    }) {
        return None;
    }
    Some(Proposal {
        card,
        meta: meta(&rows[at].meta)["connect_ci"].clone(),
        covered: after.iter().any(|m| m.kind == "choices"),
    })
}

fn decided(d: &Daemon, id: u64, card: u64, state: &str, text: &str) {
    say(
        d,
        id,
        text,
        &json!({"what": "connect_ci", "card": card, "state": state}),
    );
}

/// What applying a proposal came to; each is also said in the chat.
enum Applied {
    Written(String),
    /// The registration had changed: a new preview is in the chat.
    NewPreview(String),
    Refused(String),
}

fn apply(d: &Daemon, id: u64, pr: &Proposal, who: &str, principal: &Principal) -> Applied {
    let fail = |e: String| {
        say(
            d,
            id,
            &format!("CI not connected: {e}"),
            &json!({"what": "connect_ci_refused"}),
        );
        Applied::Refused(e)
    };
    let found = session(d, id).and_then(|(_, pid)| project(d, pid));
    let p = match found {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    let text = match registration(d, &p.id) {
        Ok(t) => t,
        Err(e) => return fail(e),
    };
    if has_ci(&p, &text) {
        decided(d, id, pr.card, "stale", ALREADY);
        return Applied::Refused(ALREADY.into());
    }
    let seen = pr.meta["registration"].as_str().unwrap_or_default();
    if crate::lan::sha256_hex(text.as_bytes()) != seen {
        decided(
            d,
            id,
            pr.card,
            "stale",
            "The registration changed since that preview, so nothing was written. Here is a new \
             one.",
        );
        return match make_proposal(d, id, pr.meta["workflow"].as_str()) {
            Ok(diff) => Applied::NewPreview(diff),
            Err(e) => fail(e),
        };
    }
    let change = json!({"set": pr.meta["set"], "confirm": true});
    let caller = Caller {
        who: who.to_string(),
        principal: *principal,
    };
    match crate::settings::set_project_expecting(d, &p.id, &change, &caller, Some(seen)) {
        Ok(_) => {
            let text = format!("CI connected: [ci] is in the registration of {}", p.id);
            decided(d, id, pr.card, "applied", &text);
            let _ = crate::setup_session::set_progress_of(d, id, "connected", "done");
            Applied::Written(text)
        }
        Err((_, e)) => fail(e),
    }
}

/// Only the owner, never a step's agent or a viewer.
fn is_the_owner(d: &Daemon, who: &str, principal: &Principal) -> bool {
    crate::attention::is_owner(d, who)
        && matches!(
            principal,
            Principal::OwnerLocal
                | Principal::Device {
                    role: Role::Owner,
                    ..
                }
        )
}

/// What an owner message of a session does to a pending proposal. `answers` is the card it was
/// clicked on. `Some` is a note for the agent's turn about what MASON did.
pub(crate) fn on_owner_message(
    d: &Daemon,
    id: u64,
    text: &str,
    answers: Option<u64>,
    who: &str,
    principal: &Principal,
) -> Option<String> {
    let choice = text.trim();
    if !matches!(choice, CONNECT | NOT_NOW) || !is_the_owner(d, who, principal) {
        return None;
    }
    let _one = lock();
    let pr = pending(d, id)?;
    // A click answers the card it was on; typed words answer the newest card only.
    if answers.map_or(pr.covered, |a| a != pr.card) {
        return None;
    }
    if choice == NOT_NOW {
        decided(d, id, pr.card, "declined", "CI left as it is");
        return Some("MASON wrote nothing: the owner chose not to connect CI now.".into());
    }
    Some(match apply(d, id, &pr, who, principal) {
        Applied::Written(t) => format!("MASON did it. {t}."),
        Applied::NewPreview(_) => "MASON wrote nothing: the registration had changed since the \
                                   preview. A new preview is shown to the owner."
            .into(),
        Applied::Refused(e) => format!("MASON wrote nothing: {e}"),
    })
}

/// `mason ci setup <project> --connect`: apply the pending proposal of the project's newest CI
/// setup session. Owner only (the route's guard), checked again here.
pub fn connect(
    d: &Arc<Daemon>,
    name: &str,
    who: &str,
    principal: &Principal,
) -> Result<Value, (u16, String)> {
    if !is_the_owner(d, who, principal) {
        return Err((403, "only the owner can connect CI".into()));
    }
    let pid = d
        .project_id_by_name(name)
        .ok_or_else(|| (404, format!("no project {name:?}")))?;
    let s = d
        .store
        .all_owner_sessions(None)
        .map_err(|e| (500, e.to_string()))?
        .into_iter()
        .find(|s| s.kind == KIND && s.project == Some(pid.0))
        .ok_or_else(|| (404, format!("{name} has no CI setup session; start one")))?;
    let _one = lock();
    let pr = pending(d, s.id).ok_or_else(|| {
        (
            409,
            format!("{name} has no pending proposal; ask the CI setup agent for one"),
        )
    })?;
    match apply(d, s.id, &pr, who, principal) {
        Applied::Written(t) => Ok(json!({"result": "applied", "text": t, "session": s.id})),
        Applied::NewPreview(diff) => Err((
            409,
            format!(
                "the registration changed since the preview, so nothing was written. The new one, \
                 to apply with --connect again:\n{diff}"
            ),
        )),
        Applied::Refused(e) => Err((409, e)),
    }
}

/// Whether the CI card has a first reading: `[ci]` is in the registration, the watch is on and
/// the card says something other than `unknown`.
pub(crate) fn has_first_reading(d: &Daemon, p: &ProjectCfg) -> bool {
    p.services.ci.is_some() && {
        let (reading, watch_off) = crate::projects_view::ci_reading(d, p);
        !watch_off && reading.state != "unknown"
    }
}

/// The progress of a CI setup: what the agent reported, with `connected` and `first_reading`
/// read from the registration and the card instead.
pub fn progress(d: &Daemon, s: &OwnerSessionRow) -> Vec<(&'static str, String)> {
    let mut out = crate::setup_session::progress(d, &CI_SETUP_STEPS, s);
    let p = crate::setup_session::project_of(d, s);
    let connected = p.as_ref().is_some_and(|p| p.services.ci.is_some());
    let read = p.as_ref().is_some_and(|p| has_first_reading(d, p));
    for (step, state) in &mut out {
        let done = match *step {
            "connected" => connected,
            "first_reading" => read,
            _ => continue,
        };
        if done {
            *state = "done".into();
        } else if state == "done" {
            *state = "doing".into();
        }
    }
    out
}
