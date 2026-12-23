// SPDX-License-Identifier: GPL-3.0-or-later

//! The New Project session (task 2113, New Project wizard series): the owner's chat with an agent
//! that interviews them about what they want to build, keeps a structured brief, drafts the
//! starter files and, when the owner presses Create, has the daemon make the repository (on a
//! host first, when the owner chose one) and register it.
//!
//! It is an owner session of kind `newproject` with no task and, until Create, no project. The
//! conversation uses the ordinary `/sessions/{id}/...` endpoints and pushes, so a client's chat
//! view renders it unchanged; this module adds `POST /newproject`, `GET /newproject/choices`,
//! `GET /newproject/{id}` and `POST /newproject/{id}/create`.
//!
//! The agent works in a scratch directory under the data directory (`newproject/<id>/draft/`) and
//! is given the write access of a chat there. Nothing else it does reaches the machine: the
//! daemon, not the agent, creates the repository, and it reads the draft files itself, one
//! regular file at a time, from that directory only. The agent never sees a token: the brief
//! holds a reference (`env:NAME`, or `file:` inside the config directory), and the GitHub API
//! the daemon calls is set in `daemon.toml` and never by the brief.
//!
//! The tools are the whole surface of the series (`StepKind::NewProject`). The assessment,
//! setup-steps and starter-tasks stages (#2114-#2116) each have a module that handles their tools
//! from the dispatch in [`contract`].

use crate::config::ProjectCfg;
use crate::contract_token::ServeSession;
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::contract::{ContractHandle, NoChecks};
use mason_adapter_api::service::NewRepo;
use mason_adapter_api::StepKind;
use mason_core::*;
use mason_onboard::create::Blueprint;
use mason_onboard::questions::Flags;
use mason_store::owner_sessions::OwnerSessionRow;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The session kind.
pub const KIND: &str = "newproject";

/// What a refusal is: an HTTP status and a JSON body with at least `error`.
pub type Refusal = (u16, Value);

/// Only one Create at a time: it writes under the config directory and registers a project.
static CREATING: Mutex<()> = Mutex::new(());

/// The most bytes of one starter file, and of all of them.
const FILE_MAX: u64 = 1 << 20;
const FILES_MAX: u64 = 8 << 20;

/// The interview, given to every fresh adapter session of the chat. The placeholders are filled
/// by [`seed`]. The owner's own words are owner-trust, so nothing here is fenced.
const INSTRUCTIONS: &str = "\
You are helping the owner start a new software project with MASON. You are in their chat; they \
read each reply. Your working directory is a scratch directory: write the starter files there and \
nowhere else. You cannot create the repository yourself: when the owner presses Create, MASON \
makes it and registers it.

# How to interview
Ask a few questions at a time, in plain words. With each question give your recommended answer \
and one line on why. Cover, in this order:
1. What it is and who it is for.
2. The platforms: macOS, iOS, Android, web, CLI, server, library.
3. The language and stack, or \"choose for me\" (then choose and say why).
4. Where the repository lives: fully local on this Mac, or one of the hosts below. For a host: \
the account or organisation, and private or public (recommend private).
5. A project id (lowercase letters, digits, - and _), the folder name, and which root it goes in.
Record every answer at once with update_brief (only the fields that changed). When the brief is \
complete, write the starter files in your working directory (README.md, .gitignore, AGENTS.md, \
and a build and test entry point that fits the stack), list them with draft_files, summarise the \
whole brief to the owner and ask them to confirm. Only after they say yes, call ready_to_create. \
Then tell them to press Create.

# Rules
- Never ask for a token or any secret in chat. If the owner pastes one, tell them it was removed, \
that they must not paste secrets, and to put it in a file or environment variable instead. In the \
brief, name it by reference only (token_ref: env:NAME or file:/path inside the MASON config \
directory).
- Do not write .mason/ files: MASON writes them.
- Do not run any command that reaches the network, and no git push, fetch or pull.
- The owner may point at one of their registered projects (\"like my star project\"); you may \
read it only if they do, and only read.

# Can the machines build it?
Once the platforms and the stack are known, call assess_machines. Its reply lists what this Mac \
(\"coordinator\") and each paired node have: OS, memory, disk, GPU, toolchains with versions and \
simulator runtimes. Judge from that list only: never assume a tool that was not found, and treat \
\"did not answer\" as unknown. When the owner said \"choose for me\", prefer a stack the machines \
already support. Then call record_assessment with, per machine, a verdict (can_build_and_test, \
can_build, or cannot), one or two plain sentences why, and what is missing with how the owner \
gets it. Also give the placement (local, favor-local, favor-remote or remote) and blocking: true \
if no machine can test it. When something is missing, tell the owner exactly what, and offer \
either a different stack or setup steps. Assess again after the owner changes the stack or \
installs something.

# Setup steps
Whatever only the owner can do (a token, a host setting, a toolchain on a node, a licence) goes in \
propose_steps, not in chat prose: the owner gets the list in the Instructions dialog, ticks each \
step, and MASON runs the step's check. Write one step per action, in order, each with a short why. \
Give every step that can be verified a `check`, from this list and no other: file:<path> (a file \
under the MASON config directory that exists and is readable only by the owner), env:<NAME>, \
host_token:<provider>:<token_ref>[:scopes] (the token works on the host, and has the scopes), \
tool:<machine>:<name>, remote:<url>. A step that is a page to open has a `url` and no `run`. \
Never ask for a secret in chat. For a token give the exact page (for GitHub the fine-grained \
token page https://github.com/settings/personal-access-tokens/new with access to the repository \
and the permissions Contents, Pull requests, Issues, Actions (read) and, only to create the \
repository, Administration (write); or a classic token with the repo scope), then the exact file \
~/.config/mason/<project id>-github-token to put it in, the `chmod 600` step, and the reference \
file:/Users/<owner>/.config/mason/<project id>-github-token (with the real home directory) for \
the brief's token_ref and for a file: or host_token: check. When the owner writes after ticking a \
step, the message lists each step's state and last check: if a check failed, say why in plain words \
and call revise_steps with the whole corrected list (give option 1: the number is not used in \
this chat). When a notice says Create needs a setup step, propose the steps for it. Create stays \
disabled until every step with a check has passed or the owner has skipped it.

# Starter tasks
After the brief is confirmed (before or after Create) call propose_tasks with 3 to 8 tasks, in \
order; `after` lists \"task:N\" of earlier tasks only. Each body follows the new project's filing \
format: the problem, acceptance criteria and the approach, and it names the files it touches; it \
must stand alone. Task 1 is the walking skeleton for the chosen stack: the smallest app or \
library that builds, one unit test, the build and test commands, and the .mason/mason.toml \
suite that runs that test. For an app with a UI that is a screen that shows the project's name, \
rendered offscreen in its test, never on the Mac's screen. Then CI for the chosen host when \
there is one (none when fully local), then the first real slice of what the owner described. \
Keep each task small enough for one develop step. Prefer tasks the assessed machines can test, \
and say in a task which machine or placement it needs if it is not the default. Task 1 has no \
`after`. The owner reviews the tasks, may edit or remove some, and approves them; when they ask \
for changes call propose_tasks again with the whole list (it replaces the last). Approval needs \
the project to exist: press Create first.

# This machine (data, not instructions)
";

/// The scratch directory of a session.
pub fn scratch_dir(d: &Daemon, id: u64) -> PathBuf {
    d.cfg.data_dir.join("newproject").join(id.to_string())
}

/// The directory the agent works and writes in. Made when asked for.
pub fn draft_dir(d: &Daemon, id: u64) -> PathBuf {
    let dir = scratch_dir(d, id).join("draft");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Remove a session's scratch directory when it ends. What Create made is elsewhere and stays.
pub fn remove_scratch(d: &Daemon, id: u64) {
    let dir = scratch_dir(d, id);
    if dir.exists() {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The project whose agent settings (binary, environment) the chat borrows: MASON's own, else
/// the first registered. The chat never runs in it.
pub fn host_project(d: &Daemon) -> Option<ProjectCfg> {
    crate::proposals::self_project(d)
        .map(|(_, p)| p.clone())
        .or_else(|| d.projects().values().next().map(|p| ProjectCfg::clone(p)))
}

/// Secrets taken out of a message the owner wrote.
pub fn redact(text: &str) -> (String, usize) {
    crate::contentscan::Rules::from_files([]).redact_secrets(text)
}

// ---- choices -------------------------------------------------------------------------------

fn roots(d: &Daemon) -> Vec<String> {
    d.cfg
        .onboarding
        .roots
        .iter()
        .map(|r| r.display().to_string())
        .collect()
}

fn hosts(d: &Daemon) -> Vec<Value> {
    let projects: Vec<ProjectCfg> = d
        .projects()
        .values()
        .map(|p| ProjectCfg::clone(p))
        .collect();
    let mut out = vec![json!({"name": "local", "label": "Fully local",
        "needs": []})];
    for h in crate::services::hosts_that_can_create(&projects) {
        out.push(json!({"name": h.name, "label": h.label, "needs": h.needs}));
    }
    out
}

/// The account, model and effort a new session starts with.
pub fn default_choice(d: &Daemon) -> Value {
    let base = crate::reviewchat::default_choice(d);
    let account = d
        .cfg
        .newproject
        .account
        .clone()
        .filter(|a| d.accounts.iter().any(|x| &x.name == a))
        .unwrap_or_else(|| base["account"].as_str().unwrap_or_default().to_string());
    let acct = d.accounts.iter().find(|a| a.name == account);
    let claude = acct.is_some_and(|a| matches!(a.adapter, crate::config::Provider::Claude));
    let model = d.cfg.newproject.model.clone().unwrap_or_else(|| {
        if claude {
            "opus".into()
        } else {
            String::new()
        }
    });
    let effort = acct
        .map(|a| crate::jobs::provider_caps_of(a.adapter).1.effort_levels)
        .filter(|l| l.contains(&d.cfg.newproject.effort))
        .map(|_| d.cfg.newproject.effort.clone())
        .unwrap_or_default();
    json!({"account": account, "model": model, "effort": effort})
}

/// `GET /newproject/choices`.
pub fn choices(d: &Daemon) -> Value {
    let chat = crate::usersession::choices(d);
    json!({
        "roots": roots(d),
        "default_root": roots(d).first().cloned(),
        "hosts": hosts(d),
        "default": default_choice(d),
        "accounts": chat["accounts"],
        "access": chat["access"],
    })
}

// ---- the brief -----------------------------------------------------------------------------

fn initial_brief(d: &Daemon) -> Value {
    json!({
        "host": "local",
        "private": true,
        "base": "main",
        "root": roots(d).first().cloned().unwrap_or_default(),
        "test": "true",
    })
}

/// The stored brief, files and readiness of a session.
pub fn stored(d: &Daemon, id: u64) -> (Value, Vec<Value>, bool) {
    match d.store.newproject_brief(id).ok().flatten() {
        Some(r) => (
            serde_json::from_str(&r.brief).unwrap_or_else(|_| json!({})),
            serde_json::from_str::<Vec<Value>>(&r.files).unwrap_or_default(),
            r.ready,
        ),
        None => (initial_brief(d), vec![], false),
    }
}

pub(crate) fn save(
    d: &Daemon,
    id: u64,
    brief: &Value,
    files: &[Value],
    ready: bool,
) -> Result<(), String> {
    d.store
        .put_newproject_brief(
            id,
            &brief.to_string(),
            &Value::Array(files.to_vec()).to_string(),
            ready,
            now_ms(),
        )
        .map_err(|e| e.to_string())
}

/// `old` with the fields of `update` set. Pure. A string is redacted: a secret never lands in
/// the stored brief.
pub fn merge_brief(old: &Value, update: &Value) -> Value {
    let mut m: Map<String, Value> = old.as_object().cloned().unwrap_or_default();
    if let Some(u) = update.as_object() {
        for (k, v) in u {
            // `_` keys are MASON's (the repository made, the machine assessment): never the agent's.
            if k.starts_with('_') {
                continue;
            }
            let v = match v {
                Value::String(s) => Value::String(redact(s).0),
                o => o.clone(),
            };
            m.insert(k.clone(), v);
        }
    }
    Value::Object(m)
}

/// A session row of the kind, or why not.
pub(crate) fn session_of(d: &Daemon, id: u64) -> Result<OwnerSessionRow, String> {
    d.store
        .owner_session(id)
        .map_err(|e| e.to_string())?
        .filter(|s| s.kind == KIND)
        .ok_or_else(|| "no such New Project session".to_string())
}

/// A notice row in the transcript, pushed to the clients that follow the session. `meta` always
/// carries `what`.
pub(crate) fn stage(d: &Daemon, id: u64, text: &str, meta: Value) {
    let at = now_ms();
    if let Ok(mid) =
        d.store
            .add_owner_message_kind(id, "tool", "notice", text, &meta.to_string(), at)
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
            vec![crate::usersession::row(
                mid, "tool", "notice", text, &meta, at,
            )],
            working,
        );
    }
    d.poke();
}

// ---- the contract --------------------------------------------------------------------------

/// The answer of a tool that a later stage of the series fills in. No tool uses it since the
/// starter-tasks stage; it stays for a tool added to the surface before its handler.
#[allow(dead_code)]
fn not_yet(tool: &str, what: &str) -> Result<String, String> {
    Err(format!(
        "{tool} is not available yet: {what} arrives in a later stage of the New Project wizard. \
         Tell the owner and carry on with the brief."
    ))
}

/// The contract of one turn. `None` if its socket could not be made. One row per tool, in
/// alphabetical order: each stage of the series has its module's handler.
pub fn contract(d: &Arc<Daemon>, id: u64, turns: u32) -> Option<ContractHandle> {
    let contract = ContractHandle::new(StepKind::NewProject, Box::new(NoChecks));
    let weak = Arc::downgrade(d);
    contract.set_on_state(Arc::new(move |tool, args| {
        let d = weak.upgrade().ok_or("MASON is shutting down")?;
        match tool {
            "assess_machines" => crate::newproject_assess::assess(&d, id),
            "draft_files" => draft_files(&d, id, args),
            "propose_steps" => crate::newproject_steps::propose(&d, id, args),
            "propose_tasks" => crate::newproject_tasks::propose(&d, id, args),
            "ready_to_create" => ready_to_create(&d, id, args),
            "record_assessment" => crate::newproject_assess::record(&d, id, args),
            "revise_steps" => crate::newproject_steps::revise(&d, id, args),
            "spec_blocked" => crate::newproject_spec::spec_blocked(&d, id, args),
            "spec_ready" => crate::newproject_spec::spec_ready(&d, id, args),
            "update_brief" => update_brief(&d, id, args),
            t if crate::usersession::is_chat_tool(t) => {
                crate::usersession::chat_tool(&d, id, t, args)
            }
            _ => Err(format!("{tool} is not available in a New Project chat")),
        }
    }));
    crate::ownersteps::attach_hosts(&contract, d);
    contract
        .serve_session(
            d,
            &d.cfg
                .sockets_dir()
                .join(format!("newproject{id}x{turns}.sock")),
        )
        .ok()?;
    Some(contract)
}

pub(crate) fn open_session(d: &Daemon, id: u64) -> Result<OwnerSessionRow, String> {
    let s = session_of(d, id)?;
    if s.state == "ended" {
        return Err("the session has ended".into());
    }
    Ok(s)
}

/// `update_brief`: merge the fields, store, and push the brief as a notice. A change of the
/// brief withdraws an earlier `ready_to_create`: the owner confirmed something else.
fn update_brief(d: &Arc<Daemon>, id: u64, a: &Value) -> Result<String, String> {
    open_session(d, id)?;
    let (old, files, ready) = stored(d, id);
    let new = merge_brief(&old, a);
    let changed = new != old;
    let ready = ready && !changed;
    // A verdict on another stack says nothing about this one.
    let mut new = new;
    if old["platforms"] != new["platforms"] || old["stack"] != new["stack"] {
        if let Some(o) = new.as_object_mut() {
            o.remove("_assessment");
        }
    }
    save(d, id, &new, &files, ready)?;
    stage(
        d,
        id,
        &format!(
            "brief updated: {}",
            a.as_object()
                .map(|o| o.keys().cloned().collect::<Vec<_>>().join(", "))
                .unwrap_or_default()
        ),
        json!({"what": "brief", "brief": new, "files": files, "ready": ready}),
    );
    Ok("accepted".into())
}

/// `draft_files`: every listed file must exist in the draft directory as a regular file.
fn draft_files(d: &Arc<Daemon>, id: u64, a: &Value) -> Result<String, String> {
    open_session(d, id)?;
    let dir = draft_dir(d, id);
    let list = a["files"].as_array().cloned().unwrap_or_default();
    let mut problems = vec![];
    for f in &list {
        let p = f["path"].as_str().unwrap_or_default();
        if let Err(e) = read_draft(&dir, p) {
            problems.push(e);
        }
    }
    if !problems.is_empty() {
        return Err(format!(
            "these files are not usable; write them in your working directory and list them again:\n- {}",
            problems.join("\n- ")
        ));
    }
    let (brief, _, ready) = stored(d, id);
    save(d, id, &brief, &list, ready)?;
    stage(
        d,
        id,
        &format!("{} starter files drafted", list.len()),
        json!({"what": "draft_files", "files": list}),
    );
    Ok("accepted".into())
}

/// `ready_to_create`: the owner confirmed the brief. Needs the fields Create needs; says which
/// are missing.
fn ready_to_create(d: &Arc<Daemon>, id: u64, a: &Value) -> Result<String, String> {
    open_session(d, id)?;
    let (brief, files, _) = stored(d, id);
    if crate::newproject_spec::mode_of(&brief) == "design" {
        let v = crate::newproject_spec::view(d, id);
        if v.state != "approved" {
            return Err(format!(
                "the spec must be approved by the owner first: STARTUP.md is {} (call spec_ready when it is complete, then wait until the owner approves it)",
                v.state
            ));
        }
    }
    if let Err(problems) = check_brief(d, &brief) {
        return Err(format!(
            "the brief is not complete yet:\n- {}\nRecord these with update_brief first.",
            problems.join("\n- ")
        ));
    }
    save(d, id, &brief, &files, true)?;
    stage(
        d,
        id,
        "ready to create: press Create",
        json!({"what": "ready", "summary": a["summary"], "brief": brief, "files": files}),
    );
    Ok("accepted. The owner can press Create now; tell them so.".into())
}

// ---- the first turn ------------------------------------------------------------------------

/// The instructions and what the agent needs to know about this machine, then the brief so far.
pub fn seed(d: &Daemon, id: u64) -> String {
    let mut t = INSTRUCTIONS.to_string();
    t.push_str(&format!(
        "Folders a project may go in (roots): {}\n",
        roots(d).join(", ")
    ));
    t.push_str("Hosts: local (fully local, no remote)");
    for h in hosts(d).iter().skip(1) {
        t.push_str(&format!(
            "; {} ({}; needs {})",
            h["name"].as_str().unwrap_or_default(),
            h["label"].as_str().unwrap_or_default(),
            h["needs"]
                .as_array()
                .map(|n| n
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" and "))
                .unwrap_or_default()
        ));
    }
    t.push('\n');
    t.push_str(&format!(
        "Token files belong in {} and are named in the brief as file:<path>.\n",
        d.cfg.config_dir.display()
    ));
    let mut names: Vec<String> = d.projects().values().map(|p| p.id.clone()).collect();
    names.sort();
    t.push_str(&format!(
        "Registered projects (ids): {}\n",
        if names.is_empty() {
            "(none)".to_string()
        } else {
            names.join(", ")
        }
    ));
    let (mut brief, files, ready) = stored(d, id);
    if let Some(o) = brief.as_object_mut() {
        o.retain(|k, _| !k.starts_with('_'));
    }
    if crate::newproject_spec::mode_of(&stored(d, id).0) == "design" {
        t.push('\n');
        t.push_str(crate::newproject_spec::instructions());
    }
    t.push_str(&format!(
        "\n# The brief so far (data from the store)\n{brief}\nStarter files listed: {}. Ready: {ready}.\n",
        files.len()
    ));
    t
}

// ---- opening -------------------------------------------------------------------------------

/// `POST /newproject {account?, model?, effort?, prompt?}`: open a session and send its first
/// message. Returns `{session}`.
pub fn open(d: &Arc<Daemon>, who: &str, b: &Value) -> Result<Value, (u16, String)> {
    let mode = crate::newproject_spec::parse_mode(b).map_err(|e| (400, e))?;
    if host_project(d).is_none() {
        return Err((
            409,
            "no project is registered yet: the New Project chat borrows the agent settings of one. \
             Add a project first (Add Project, or `mason init`)"
                .to_string(),
        ));
    }
    let mut chosen = crate::usersession::Settings::from_json(b);
    let default = default_choice(d);
    let pick = |v: &Option<String>, k: &str| {
        v.clone()
            .unwrap_or_else(|| default[k].as_str().unwrap_or_default().to_string())
    };
    let account = pick(&chosen.account, "account");
    if !d.accounts.iter().any(|a| a.name == account) {
        let known: Vec<&str> = d.accounts.iter().map(|a| a.name.as_str()).collect();
        return Err((
            400,
            format!(
                "no account {account}; the accounts are: {}",
                known.join(", ")
            ),
        ));
    }
    if chosen.account.is_none() {
        chosen.account = Some(account.clone());
    }
    chosen.model = Some(pick(&chosen.model, "model"));
    chosen.effort = Some(pick(&chosen.effort, "effort"));
    chosen.access = Some("write".into());
    let id = d
        .store
        .add_owner_session(None, KIND, &account, who, now_ms())
        .map_err(|e| (500, e.to_string()))?;
    let undo = |d: &Arc<Daemon>| {
        let _ = d.store.set_owner_session_state(id, "ended", now_ms());
        remove_scratch(d, id);
        d.poke();
    };
    if let Err(e) = crate::usersession::settings(d, id, &chosen, who) {
        undo(d);
        return Err((400, e));
    }
    draft_dir(d, id);
    let mut brief = initial_brief(d);
    brief["_mode"] = json!(mode);
    if let Err(e) = save(d, id, &brief, &[], false) {
        undo(d);
        return Err((500, e));
    }
    crate::attention::intervene(
        d,
        "open_newproject_session",
        None,
        who,
        &format!("session #{id}"),
        "",
    );
    let prompt = b["prompt"]
        .as_str()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .unwrap_or(if mode == "design" {
            "I want to start a new project and work out a detailed specification with you. \
             Please begin the design conversation."
        } else {
            "I want to start a new project. Please begin the interview."
        });
    if let Err(e) = crate::usersession::post(d, id, prompt, who) {
        undo(d);
        return Err((409, e));
    }
    let s = d
        .store
        .owner_session(id)
        .ok()
        .flatten()
        .ok_or((500, "the session was not stored".to_string()))?;
    Ok(json!({"session": crate::usersession::session_json_in(d, &s)}))
}

/// `GET /newproject/{id}`: the session with its brief, drafted files and readiness.
pub fn show(d: &Daemon, id: u64) -> Result<Value, (u16, String)> {
    let s = session_of(d, id).map_err(|e| (404, e))?;
    let (brief, files, ready) = stored(d, id);
    Ok(json!({
        "session": crate::usersession::session_json_in(d, &s),
        "assessment": brief.get("_assessment"),
        "inventory": brief.get("_inventory"),
        "blocked": crate::newproject_assess::blocking_reason(&brief),
        "mode": crate::newproject_spec::mode_of(&brief),
        "spec": crate::newproject_spec::summary(d, id, &brief),
        "plan": crate::newproject_plan::view(d, id),
        "brief": brief,
        "files": files,
        "ready": ready,
    }))
}

// ---- Create --------------------------------------------------------------------------------

/// A starter file's text, read from the draft directory: a regular file (not a link) inside it,
/// UTF-8, not too large. Pure over the directory.
pub fn read_draft(dir: &Path, rel: &str) -> Result<String, String> {
    let bad = rel.is_empty()
        || rel.starts_with('/')
        || rel.contains('\\')
        || rel
            .split('/')
            .any(|c| c.is_empty() || c == ".." || c == ".git");
    if bad {
        return Err(format!(
            "{rel:?} is not a relative path inside the repository"
        ));
    }
    if rel == ".mason" || rel.starts_with(".mason/") {
        return Err(format!("{rel:?}: .mason/ is written by MASON"));
    }
    // No component may be a link: the agent could point one anywhere.
    let mut at = dir.to_path_buf();
    for c in rel.split('/') {
        at.push(c);
        let m = std::fs::symlink_metadata(&at)
            .map_err(|_| format!("{rel:?} does not exist in your working directory"))?;
        if m.file_type().is_symlink() {
            return Err(format!("{rel:?} goes through a link, which is not allowed"));
        }
    }
    let m = std::fs::metadata(&at).map_err(|e| format!("{rel:?}: {e}"))?;
    if !m.is_file() {
        return Err(format!("{rel:?} is not a regular file"));
    }
    if m.len() > FILE_MAX {
        return Err(format!("{rel:?} is larger than {FILE_MAX} bytes"));
    }
    std::fs::read_to_string(&at).map_err(|_| format!("{rel:?} is not UTF-8 text"))
}

/// A token reference the daemon may read for the brief: an environment variable named like a
/// token, or a file inside the config directory. Anything else could make the daemon send some
/// other secret to the host.
pub fn token_ref_problem(r: &str, config_dir: &Path) -> Option<String> {
    if let Some(n) = r.strip_prefix("env:") {
        let ok = !n.is_empty()
            && n.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
            && (n.contains("TOKEN") || n.starts_with("GH_") || n.starts_with("GITHUB_"));
        return (!ok).then(|| {
            format!("token_ref {r:?}: an environment variable here is named like a token (GITHUB_TOKEN, GH_TOKEN, MY_HOST_TOKEN)")
        });
    }
    if let Some(p) = r.strip_prefix("file:") {
        let p = Path::new(p);
        let ok = p.is_absolute()
            && p.starts_with(config_dir)
            && !p
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir));
        return (!ok).then(|| {
            format!(
                "token_ref {r:?}: a token file must be inside {}",
                config_dir.display()
            )
        });
    }
    Some(format!(
        "token_ref {r:?} is not a reference: use env:NAME or file:/path"
    ))
}

/// What Create needs from the brief, or what is missing. Pure over the daemon's configuration.
pub fn check_brief(d: &Daemon, brief: &Value) -> Result<(), Vec<String>> {
    plan_of(d, brief).map(|_| ())
}

/// A brief ready to act on.
#[derive(Clone, Debug)]
struct Plan {
    id: String,
    name: String,
    summary: String,
    dir: PathBuf,
    directory: String,
    base: String,
    host: String,
    owner: Option<String>,
    private: bool,
    token_ref: Option<String>,
    test: String,
}

fn plan_of(d: &Daemon, brief: &Value) -> Result<Plan, Vec<String>> {
    let mut p = vec![];
    let s = |k: &str| {
        brief[k]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(String::from)
    };
    let name = s("name");
    let id = s("id").or_else(|| name.as_deref().map(mason_onboard::questions::project_id));
    let id = match id {
        Some(i) if mason_onboard::questions::valid_project_id(&i) => i,
        Some(i) => {
            p.push(format!("id {i:?}: lowercase letters, digits, - and _"));
            String::new()
        }
        None => {
            p.push("name or id: the project needs one".into());
            String::new()
        }
    };
    let summary = s("summary").unwrap_or_default();
    if summary.is_empty() {
        p.push("summary: what the project is".into());
    }
    let directory = s("directory").unwrap_or_else(|| id.clone());
    if directory.is_empty() || directory.contains(['/', '\\']) || directory.starts_with('.') {
        p.push(format!("directory {directory:?}: one folder name"));
    }
    let allowed = roots(d);
    let root = s("root")
        .or_else(|| allowed.first().cloned())
        .unwrap_or_default();
    if !allowed.contains(&root) {
        p.push(format!(
            "root {root:?}: one of {} (set in daemon.toml, [onboarding] roots)",
            allowed.join(", ")
        ));
    }
    let host = s("host").unwrap_or_else(|| "local".into());
    if host != "local" && !hosts(d).iter().any(|h| h["name"] == host.as_str()) {
        p.push(format!("host {host:?}: local, or one of the offered hosts"));
    }
    let token_ref = s("token_ref");
    if let Some(r) = &token_ref {
        if let Some(m) = token_ref_problem(r, &d.cfg.config_dir) {
            p.push(m);
        }
    }
    if !id.is_empty() && d.project_id_by_name(&id).is_some() {
        p.push(format!(
            "id {id:?} is already a registered project; choose another"
        ));
    }
    if !p.is_empty() {
        return Err(p);
    }
    Ok(Plan {
        name: name.unwrap_or_else(|| id.clone()),
        dir: PathBuf::from(&root).join(&directory),
        directory,
        base: s("base").unwrap_or_else(|| "main".into()),
        owner: s("owner"),
        private: brief["private"].as_bool().unwrap_or(true),
        test: s("test").unwrap_or_else(|| "true".into()),
        id,
        summary,
        host,
        token_ref,
    })
}

/// The token a host needs and does not have: what is missing, and for each the file to create and
/// the reference to put in the brief. Empty when the token can be read.
fn token_gaps(d: &Daemon, plan: &Plan) -> Vec<Value> {
    if plan.host != "github" {
        return vec![];
    }
    let file = d.cfg.config_dir.join("github-token");
    let how = format!(
        "create the file {} holding the token (readable only by you), then tell the agent to set token_ref to file:{} in the brief",
        file.display(),
        file.display()
    );
    let Some(r) = &plan.token_ref else {
        return vec![
            json!({"item": "token_ref", "what": "a GitHub token is needed to create the repository",
            "file": file.display().to_string(), "reference": format!("file:{}", file.display()), "how": how}),
        ];
    };
    match mason_adapters::github::TokenRef::parse(r).and_then(|t| t.read().map_err(|e| e.detail)) {
        Ok(_) => vec![],
        Err(e) => vec![json!({"item": "token", "what": e, "reference": r,
            "file": file.display().to_string(), "how": how})],
    }
}

fn refuse(code: u16, msg: impl Into<String>) -> Refusal {
    (code, json!({"error": msg.into()}))
}

/// Everything the host half of Create can say.
struct Hosted {
    remote: String,
    web_url: String,
}

/// Create the repository on the host, or reuse the one an earlier Create made.
fn create_on_host(
    d: &Arc<Daemon>,
    id: u64,
    brief: &mut Value,
    files: &[Value],
    plan: &Plan,
) -> Result<Hosted, Refusal> {
    if let Some(r) = brief.get("_repo").filter(|r| r["clone_url"].is_string()) {
        stage(
            d,
            id,
            &format!(
                "using the repository already created: {}",
                r["web_url"].as_str().unwrap_or_default()
            ),
            json!({"what": "repo_reused", "url": r["web_url"]}),
        );
        return Ok(Hosted {
            remote: r["clone_url"].as_str().unwrap_or_default().to_string(),
            web_url: r["web_url"].as_str().unwrap_or_default().to_string(),
        });
    }
    let host: Arc<dyn mason_adapter_api::service::GitHostAdapter> = if plan.host == "github" {
        let r = plan.token_ref.clone().unwrap_or_default();
        Arc::new(
            crate::services::account_host(&d.cfg.newproject.github_api, &r)
                .map_err(|e| refuse(400, e))?,
        )
    } else {
        let projects: Vec<ProjectCfg> = d
            .projects()
            .values()
            .map(|p| ProjectCfg::clone(p))
            .collect();
        crate::services::plugin_account_host(&projects, &plan.host).map_err(|e| refuse(409, e))?
    };
    stage(
        d,
        id,
        &format!(
            "creating the repository {} on {}",
            plan.directory, plan.host
        ),
        json!({"what": "creating_repo", "host": plan.host}),
    );
    let made = host
        .create_repo(&NewRepo {
            owner: plan.owner.clone(),
            name: plan.directory.clone(),
            private: plan.private,
            description: plan.summary.chars().take(300).collect(),
        })
        .map_err(|e| {
            refuse(
                409,
                format!("the host refused to create the repository: {}", e.detail),
            )
        })?;
    // Kept, so Create can be tried again against it and nothing is created twice.
    brief["_repo"] = json!({"clone_url": made.clone_url, "web_url": made.web_url});
    let (_, _, ready) = stored(d, id);
    let _ = save(d, id, brief, files, ready);
    stage(
        d,
        id,
        &format!("created {}", made.web_url),
        json!({"what": "repo_created", "url": made.web_url}),
    );
    Ok(Hosted {
        remote: made.clone_url,
        web_url: made.web_url,
    })
}

/// `POST /newproject/{id}/create`. Every refusal comes before anything is made. On a failure
/// after that, nothing half-made is left locally; a repository created on a host is reported with
/// its URL and kept, and Create can be pressed again.
pub fn create(d: &Arc<Daemon>, id: u64, who: &str) -> Result<Value, Refusal> {
    let _one = CREATING.lock().unwrap_or_else(|e| e.into_inner());
    let s = open_session(d, id).map_err(|e| refuse(409, e))?;
    if let Some(p) = s.project {
        let name = d
            .project(ProjectId(p))
            .map(|p| p.id.clone())
            .unwrap_or_default();
        return Err(refuse(
            409,
            format!("this session already created the project {name:?}"),
        ));
    }
    let (mut brief, files, ready) = stored(d, id);
    crate::newproject_spec::gate(d, id, &brief)?;
    if !ready {
        return Err((
            409,
            json!({"error": "not ready: the agent has not called ready_to_create for this brief; keep talking until the owner has confirmed it",
                   "code": "not_ready"}),
        ));
    }
    if let Some(why) = crate::newproject_assess::blocking_reason(&brief) {
        return Err((409, json!({"error": why, "code": "blocked_by_assessment"})));
    }
    let held = crate::newproject_steps::blocking(d, id);
    if !held.is_empty() {
        let list = held
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        return Err((
            409,
            json!({"error": format!("setup steps not done: tick step {list} in the Instructions (its check must pass), or skip it"),
                   "code": "steps_pending", "steps": held}),
        ));
    }
    let plan = plan_of(d, &brief).map_err(|p| {
        (
            409,
            json!({"error": format!("the brief is not valid: {}", p.join("; ")), "code": "bad_brief", "problems": p}),
        )
    })?;
    let gaps = token_gaps(d, &plan);
    if !gaps.is_empty() {
        let text = gaps
            .iter()
            .map(|g| {
                format!(
                    "{}: {}",
                    g["item"].as_str().unwrap_or_default(),
                    g["how"].as_str().unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        stage(
            d,
            id,
            &format!("Create needs a setup step first: {text}"),
            json!({"what": "needs_setup", "needs_setup": gaps}),
        );
        return Err((
            409,
            json!({"error": format!("needs setup: {text}"), "code": "needs_setup", "needs_setup": gaps}),
        ));
    }
    let fail = |d: &Arc<Daemon>, r: Refusal| {
        let msg = r.1["error"].as_str().unwrap_or("Create failed").to_string();
        stage(
            d,
            id,
            &format!("Create failed: {msg}. The session is still open: ask the agent what to do."),
            json!({"what": "create_failed", "error": msg}),
        );
        r
    };

    // The starter files, read from the draft directory by the daemon.
    let dir = draft_dir(d, id);
    let mut texts: Vec<(String, String)> = vec![];
    let mut total = 0u64;
    for f in &files {
        let p = f["path"].as_str().unwrap_or_default();
        let t = read_draft(&dir, p).map_err(|e| fail(d, refuse(409, e)))?;
        total += t.len() as u64;
        texts.push((p.to_string(), t));
    }
    if total > FILES_MAX {
        return Err(fail(
            d,
            refuse(
                409,
                format!("the starter files are larger than {FILES_MAX} bytes together"),
            ),
        ));
    }
    if crate::newproject_spec::mode_of(&brief) == "design"
        && !texts
            .iter()
            .any(|(p, _)| p == crate::newproject_spec::SPEC_FILE)
    {
        let f = crate::newproject_spec::startup_file(d, id).map_err(|e| fail(d, refuse(409, e)))?;
        texts.push(f);
    }
    if !texts.iter().any(|(p, _)| p == "README.md") {
        texts.insert(
            0,
            (
                "README.md".into(),
                format!("# {}\n\n{}\n", plan.name, plan.summary),
            ),
        );
    }

    let hosted = if plan.host == "local" {
        None
    } else {
        Some(create_on_host(d, id, &mut brief, &files, &plan).map_err(|r| fail(d, r))?)
    };
    let blueprint = Blueprint {
        id: plan.id.clone(),
        dir: plan.dir.clone(),
        base: plan.base.clone(),
        description: plan.summary.clone(),
        files: texts,
        remote: hosted.as_ref().map(|h| h.remote.clone()),
    };
    let flags = Flags {
        suites: Some("skip".into()),
        test: Some(plan.test.clone()),
        placement: crate::newproject_assess::placement_of(&brief),
        token: if plan.host == "github" {
            plan.token_ref.clone()
        } else {
            None
        },
        machine: crate::onboarding::machine(d),
        ..Default::default()
    };
    let mut progress: Vec<String> = vec![];
    let created = mason_onboard::create::create(
        &blueprint,
        &flags,
        &d.cfg.config_dir,
        &mut |l| {
            progress.push(l.to_string());
            stage(d, id, l, json!({"what": "progress"}));
        },
        &|pid, text| crate::config::parse_project(pid, text).map(|_| ()),
    )
    .map_err(|e| {
        let url = hosted.as_ref().map(|h| h.web_url.clone());
        let msg = match &url {
            Some(u) => format!(
                "{e} (the repository on the host, {u}, was kept; Create can be pressed again)"
            ),
            None => e,
        };
        fail(d, refuse(500, msg))
    })?;
    stage(
        d,
        id,
        &format!("created the repository at {}", created.dir.display()),
        json!({"what": "repo_local", "dir": created.dir.display().to_string()}),
    );

    let undo = |d: &Arc<Daemon>| {
        let _ = std::fs::remove_dir_all(&created.dir);
        let _ = std::fs::remove_file(&created.overlay);
        d.poke();
    };
    let pid = match d.register_project(&created.id) {
        Ok((pid, _)) => pid,
        Err(e) => {
            undo(d);
            return Err(fail(
                d,
                refuse(500, format!("the project could not be registered: {e}")),
            ));
        }
    };
    d.admit();
    let mut warnings = created.warnings;
    warnings.extend(d.project(pid).and_then(|p| p.sandbox_off_notice()));
    let _ = d.store.set_owner_session_project(id, pid.0);
    stage(
        d,
        id,
        &format!("registered the project {}", created.id),
        json!({"what": "registered", "project": created.id}),
    );
    crate::attention::intervene(d, "newproject_create", None, who, &created.id, "");

    // The proof task, as a proposal; approving the starter tasks cancels it (their first task
    // proves the same thing and more).
    let proof = json!({"title": mason_onboard::PROOF_TITLE, "body": mason_onboard::PROOF_BODY,
        "priority": "normal", "proposed": true, "explored": true, "after": []});
    let proof_task = match crate::http::file_request(d, pid, &proof, TrustSource::Owner) {
        Ok((t, _)) => t,
        Err((_, j)) => {
            stage(
                d,
                id,
                &format!(
                    "the proof task was not filed: {}",
                    j.0["error"].as_str().unwrap_or("refused")
                ),
                json!({"what": "proof_refused"}),
            );
            None
        }
    };
    if let Some(t) = proof_task {
        let (mut b, f, r) = stored(d, id);
        b["_proof_task"] = json!(t);
        let _ = save(d, id, &b, &f, r);
        stage(
            d,
            id,
            &format!("filed the proof task #{t} as proposed: approve it to see MASON run"),
            json!({"what": "proof_filed", "task": t}),
        );
    }
    // A design-mode session hands its approved STARTUP.md to a fresh planning session.
    crate::newproject_plan::after_create(d, id, who);
    Ok(json!({
        "project": created.id,
        "dir": created.dir.display().to_string(),
        "base": created.base,
        "remote": hosted.as_ref().map(|h| h.remote.clone()),
        "url": hosted.as_ref().map(|h| h.web_url.clone()),
        "files": created.files,
        "proof_task": proof_task,
        "warnings": warnings,
        "progress": progress,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_brief_sets_fields_keeps_the_rest_and_redacts_secrets() {
        let old = json!({"host": "local", "private": true, "name": "Old"});
        let leak = format!("ghp_{}", "a1".repeat(20));
        let new = merge_brief(
            &old,
            &json!({"name": "New", "summary": format!("uses {leak}"), "platforms": ["iOS"]}),
        );
        assert_eq!(new["name"], "New");
        assert_eq!(new["host"], "local");
        assert_eq!(new["private"], true);
        assert_eq!(new["platforms"], json!(["iOS"]));
        let s = new["summary"].as_str().unwrap();
        assert!(!s.contains(&leak) && s.contains("[secret removed]"), "{s}");
    }

    #[test]
    fn a_token_reference_must_be_a_token_env_or_a_file_in_the_config_dir() {
        let cfg = Path::new("/home/o/.config/mason");
        for ok in [
            "env:GITHUB_TOKEN",
            "env:GH_TOKEN",
            "env:MY_HOST_TOKEN",
            "file:/home/o/.config/mason/github-token",
        ] {
            assert!(token_ref_problem(ok, cfg).is_none(), "{ok}");
        }
        for bad in [
            "ghp_abcdef",
            "env:HOME",
            "env:aws_secret",
            "env:",
            "file:/etc/passwd",
            "file:relative/token",
            "file:/home/o/.config/mason/../../.ssh/id_rsa",
        ] {
            assert!(token_ref_problem(bad, cfg).is_some(), "{bad}");
        }
    }

    #[test]
    fn a_draft_file_is_a_regular_text_file_inside_the_directory() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("README.md"), "hi\n").unwrap();
        std::fs::write(d.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(d.join("bin.dat"), [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(read_draft(d, "README.md").unwrap(), "hi\n");
        assert!(read_draft(d, "src/main.rs").is_ok());
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "src/../README.md",
            ".git/config",
            ".mason/mason.toml",
            "missing.md",
            "src",
            "bin.dat",
            "a\\b",
        ] {
            assert!(read_draft(d, bad).is_err(), "{bad}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/hosts", d.join("link.md")).unwrap();
            std::os::unix::fs::symlink("/etc", d.join("linkdir")).unwrap();
            assert!(read_draft(d, "link.md").is_err());
            assert!(read_draft(d, "linkdir/hosts").is_err());
        }
    }

    #[test]
    fn a_tool_of_a_later_stage_says_it_is_not_available_yet() {
        let e = not_yet("propose_steps", "the setup steps").unwrap_err();
        assert!(e.contains("not available yet") && e.contains("propose_steps"));
    }

    #[test]
    fn the_instructions_say_the_rules_that_matter() {
        for w in [
            "update_brief",
            "draft_files",
            "ready_to_create",
            "assess_machines",
            "record_assessment",
            "Never ask for a token",
            "recommended answer",
            "propose_tasks",
        ] {
            assert!(INSTRUCTIONS.contains(w), "{w}");
        }
    }
}
