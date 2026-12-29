// SPDX-License-Identifier: GPL-3.0-or-later

//! Owner steps on decision-card options (task 1622). An option that needs the owner to run
//! something on one of MASON's machines carries the steps as data (`{host, dir?, run, why,
//! expect?}`); a steps chat can revise them while the owner carries them out, and the answer says
//! what was actually run. MASON never runs a command from `owner_steps`.
//!
//! The card keeps the steps as the agent wrote them (version 0). Each revision is stored as the
//! next version (`owner_step_versions`), keyed by the card's hash, so the card's hash, and with it
//! a waiting answer, is unchanged.

use crate::daemon::{now_ms, Daemon};
use crate::usersession::session_json;
use mason_adapter_api::card::{self, Card, OwnerStep};
use mason_core::*;
use serde_json::{json, Value};
use std::sync::Arc;

/// The session kind of a chat about an option's steps.
pub const KIND: &str = "steps";

/// The first line of a steps session's transcript; the option and card are read back from it.
const OPENED: &str = "steps chat: option ";

/// The longest note the owner may leave on one step.
pub const NOTE_MAX: usize = 500;

/// The first line of the first message of an owner session that is the help chat of an option with
/// both `open_session` and `owner_steps` (task 2514). The seed follows on the next lines.
const HELP_OPENED: &str = "help chat: option ";

/// What a help chat's marker says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelpTarget {
    pub option: usize,
    pub hash: String,
    pub diagnosis: u64,
    /// Its worktree is the fresh one at the project's base, not the task's.
    pub base: bool,
}

fn parse_help(text: &str) -> Option<HelpTarget> {
    let line = text.lines().next()?;
    let rest = line.strip_prefix(HELP_OPENED)?;
    let (n, rest) = rest.split_once(", card ")?;
    let (hash, rest) = rest.split_once(", diagnosis #")?;
    let (diagnosis, place) = rest.split_once(", where ")?;
    Some(HelpTarget {
        option: n.parse().ok()?,
        hash: hash.to_string(),
        diagnosis: diagnosis.parse().ok()?,
        base: place.trim() == "base",
    })
}

/// The marker line of a help chat's seed message.
pub fn help_marker(option: usize, hash: &str, diagnosis: u64, base: bool) -> String {
    format!(
        "{HELP_OPENED}{option}, card {hash}, diagnosis #{diagnosis}, where {}",
        if base { "base" } else { "task" }
    )
}

/// What a session is the help chat of, if it is one.
pub fn help_target(d: &Daemon, session: u64) -> Option<HelpTarget> {
    d.store
        .owner_messages(session, 0)
        .ok()?
        .iter()
        .find_map(|m| parse_help(&m.text))
}

/// The seed of a help chat: what follows the marker line.
pub fn help_seed(d: &Daemon, session: u64) -> Option<String> {
    let m = d
        .store
        .owner_messages(session, 0)
        .ok()?
        .into_iter()
        .find(|m| parse_help(&m.text).is_some())?;
    let (_, seed) = m.text.split_once('\n')?;
    Some(seed.to_string())
}

/// The open help chat of `task` for `diagnosis`; with `option`, that option's; with `base`, only
/// one in the base worktree or only one in the task's.
pub fn help_session(
    d: &Daemon,
    task: TaskId,
    diagnosis: u64,
    option: Option<usize>,
    base: Option<bool>,
) -> Option<mason_store::owner_sessions::OwnerSessionRow> {
    d.store
        .open_owner_sessions()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.kind == crate::usersession::KIND_TASK && s.task == Some(task.0))
        .find(|s| {
            help_target(d, s.id).is_some_and(|h| {
                h.diagnosis == diagnosis
                    && option.is_none_or(|o| o == h.option)
                    && base.is_none_or(|b| b == h.base)
            })
        })
}

/// The first message of a help chat: the brief the plain session would get, the card, the option
/// and its steps, and what the agent may do. Pure over its inputs.
pub fn help_prompt(
    brief: &str,
    task: u64,
    card: &Card,
    option: usize,
    version: u32,
    steps: &[OwnerStep],
) -> String {
    let steps: Vec<String> = steps
        .iter()
        .enumerate()
        .map(|(i, s)| step_text(i, s))
        .collect();
    let label = card
        .options
        .get(option.wrapping_sub(1))
        .map_or("", |o| o.label.as_str());
    format!(
        "{brief}\n\n# The question\nMASON asked the owner about task #{task}: {}\nWhy: {}\n\n\
         # The option the owner chose\nOption {option}: {label}\n\n\
         # Its steps (version {version})\n{}\n\n\
         # What I expect of you\nThe owner carries these steps out and presses Done when they \
         are finished; MASON then carries on with the task. Help them in this chat. You may read \
         the worktree you are in and change files in it when the owner asks; run no command on a \
         node or the coordinator yourself. If a step is not quite right, or what the owner \
         reports means it must change, answer briefly and call revise_steps with option {option} \
         and the whole corrected list (hosts are `coordinator`, `any` or a registered node's \
         name).",
        card.ask,
        card.why,
        steps.join("\n"),
    )
}

/// An option's steps as they stand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Current {
    pub version: u32,
    pub steps: Vec<OwnerStep>,
}

/// The names of the registered nodes: what a step's `host` may be besides `coordinator` and `any`.
pub fn node_names(d: &Daemon) -> Vec<String> {
    d.store
        .list_nodes()
        .unwrap_or_default()
        .into_iter()
        .map(|n| n.name)
        .collect()
}

fn parse_stored(text: &str) -> Vec<OwnerStep> {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(OwnerStep::from_json)
        .collect()
}

/// Whether `text` names `branch` as a whole name: `mason/p/t3` is not named by `mason/p/t31`,
/// `mason/p/t3-old` or `mason/p/t3.bak`, but is by `origin/mason/p/t3`, `mason/p/t3:file` or a
/// sentence that ends with it.
fn names_branch(text: &str, branch: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(branch).any(|(at, m)| {
        let before = text[..at].chars().next_back();
        let mut after = text[at + m.len()..].chars();
        let longer = match after.next() {
            // These join two parts of a name only when another part follows.
            Some('-' | '.' | '/') => after.next().is_some_and(word),
            next => next.is_some_and(word),
        };
        !longer && !before.is_some_and(|c| word(c) || c == '-')
    })
}

/// When a step names the task's branch, whatever its host, push that branch to the project's
/// remote so the command finds it there. A project without a remote has only the local branch,
/// which is what a `coordinator` or `any` step means, so only a node step is a problem there.
/// The problems say why the branch could not be pushed.
pub fn ensure_branch(d: &Daemon, task: TaskId, steps: &[OwnerStep]) -> Vec<String> {
    let Ok(w) = d.world() else { return vec![] };
    let Some(p) = w.tasks.get(&task).and_then(|t| d.project(t.project)) else {
        return vec![];
    };
    let branch = p.branch(task.0);
    let naming: Vec<&OwnerStep> = steps
        .iter()
        .filter(|s| names_branch(&s.run, &branch))
        .collect();
    let local = |s: &&OwnerStep| card::STEP_HOSTS.contains(&s.host.as_str());
    if naming.is_empty() || (p.remote.is_none() && naming.iter().all(local)) {
        return vec![];
    }
    let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
    let pushed = match &p.remote {
        Some(r) => {
            mason_landing::git::run(&p.path, &["push", "--porcelain", "--force", r, &refspec])
                .map_err(|e| e.to_string())
        }
        None => Err("the project has no remote".to_string()),
    };
    match pushed {
        Ok(_) => vec![],
        Err(e) => vec![format!(
            "steps: branch not on the remote; push it or give the steps another way ({branch}: {e})"
        )],
    }
}

/// Does this command line start a `gh run|pr|workflow|release` command?
fn starts_gh_repo_command(cmd: &str) -> bool {
    let mut w = cmd.split_whitespace();
    w.next() == Some("gh") && matches!(w.next(), Some("run" | "pr" | "workflow" | "release"))
}

/// The steps whose `gh run|pr|workflow|release` command names no repository (`-R <owner>/<repo>`
/// or `--repo`): run outside the project's checkout it would go to the wrong repository or fail
/// (task 2804). A step's `dir` is shown as text only, so the command itself must carry it.
pub fn gh_without_repo(steps: &[OwnerStep]) -> Vec<String> {
    steps
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            s.run.lines().any(|l| {
                let l = l.trim_start();
                starts_gh_repo_command(l)
                    && !l.split_whitespace().any(|w| {
                        w == "--repo"
                            || w.starts_with("--repo=")
                            || (w.starts_with("-R") && w.len() >= 2)
                    })
            })
        })
        .map(|(i, _)| {
            format!(
                "steps[{i}].run: a `gh run|pr|workflow|release` command must name its repository \
                 with `-R <owner>/<repo>` (or `--repo`), so it works from any directory"
            )
        })
        .collect()
}

/// Steps that cannot run on this Mac as written (see [`card::step_env_gaps`]); the project's
/// checkout is the task's project path.
pub fn env_problems(
    d: &Daemon,
    task: Option<TaskId>,
    steps: &[OwnerStep],
    at: &str,
) -> Vec<String> {
    let checkout = task.and_then(|t| {
        let w = d.world().ok()?;
        let p = d.project(w.tasks.get(&t)?.project)?;
        Some(p.path.display().to_string())
    });
    let exists = |p: &str| std::path::Path::new(p).is_dir();
    let env = card::StepEnv {
        coordinator_only: crate::place::coordinator_only(d),
        checkout: checkout.as_deref(),
        dir_exists: &exists,
    };
    card::step_env_gaps(steps, &env, at)
}

/// Why `run` does not parse as bash; `None` when it does, or when bash cannot be started. `-n`
/// reads the text and runs none of it, and the empty environment keeps `BASH_ENV` out.
pub fn not_bash(run: &str) -> Option<String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("/bin/bash")
        .args(["--norc", "--noprofile", "-n"])
        .env_clear()
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        // Bash may stop reading at the first syntax error.
        let _ = stdin.write_all(run.as_bytes());
    }
    let out = child.wait_with_output().ok()?;
    if out.status.success() {
        return None;
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let line = err.lines().next().unwrap_or("it does not parse");
    let line = line.trim_start_matches("/bin/bash: ");
    Some(card::truncate(line, 120))
}

/// Have `contract` check each `owner_steps` host against the registered nodes.
pub fn attach_hosts(contract: &mason_adapter_api::ContractHandle, d: &Arc<Daemon>) {
    attach_hosts_for(contract, d, None)
}

/// As [`attach_hosts`]; with a task, a step naming its branch gets the branch pushed.
pub fn attach_hosts_for(
    contract: &mason_adapter_api::ContractHandle,
    d: &Arc<Daemon>,
    task: Option<TaskId>,
) {
    contract.set_shell_check(Arc::new(not_bash));
    let weak = Arc::downgrade(d);
    contract.set_wait_check(Arc::new(move |named| {
        let Some(w) = weak.upgrade().and_then(|d| d.world().ok()) else {
            return vec![];
        };
        named
            .iter()
            .filter_map(|n| crate::deferred::blocker_problem(&w, task.map(|t| t.0), *n))
            .collect()
    }));
    let weak = Arc::downgrade(d);
    contract.set_steps_hook(Arc::new(move |steps| {
        // A `gh` command that names no repository only works inside the project's checkout.
        let mut problems = gh_without_repo(steps);
        if let Some(d) = weak.upgrade() {
            problems.extend(env_problems(&d, task, steps, "steps"));
        }
        if let Some(task) = task {
            problems.extend(
                weak.upgrade()
                    .map(|d| ensure_branch(&d, task, steps))
                    .unwrap_or_default(),
            );
        }
        problems
    }));
    let weak = Arc::downgrade(d);
    contract.set_host_lister(Arc::new(move || {
        weak.upgrade().map(|d| node_names(&d)).unwrap_or_default()
    }));
}

/// Steps of version `version` of option `option` (1-based): 0 is the card's own.
pub fn at_version(
    d: &Daemon,
    task: TaskId,
    hash: &str,
    card: &Card,
    option: usize,
    version: u32,
) -> Option<Vec<OwnerStep>> {
    if version == 0 {
        return Some(
            card.options
                .get(option.checked_sub(1)?)?
                .owner_steps
                .clone(),
        );
    }
    d.store
        .step_versions(task.0, hash)
        .ok()?
        .into_iter()
        .find(|r| r.option as usize == option && r.version == version)
        .map(|r| parse_stored(&r.steps))
}

/// The newest version of an option's steps; `None` for an option with no steps.
pub fn current(
    d: &Daemon,
    task: TaskId,
    hash: &str,
    card: &Card,
    option: usize,
) -> Option<Current> {
    let own = card.options.get(option.checked_sub(1)?)?;
    let latest = d
        .store
        .step_versions(task.0, hash)
        .unwrap_or_default()
        .into_iter()
        .rfind(|r| r.option as usize == option);
    match latest {
        Some(r) => Some(Current {
            version: r.version,
            steps: parse_stored(&r.steps),
        }),
        None if own.owner_steps.is_empty() => None,
        None => Some(Current {
            version: 0,
            steps: own.owner_steps.clone(),
        }),
    }
}

/// Put each option's newest steps (and `steps_version`) into a card's JSON.
pub fn overlay(d: &Daemon, task: TaskId, hash: &str, v: &mut Value) {
    let Some(card) = Card::from_json(v) else {
        return;
    };
    for i in 0..card.options.len() {
        if let Some(c) = current(d, task, hash, &card, i + 1) {
            v["options"][i]["owner_steps"] =
                json!(c.steps.iter().map(OwnerStep::to_json).collect::<Vec<_>>());
            v["options"][i]["steps_version"] = json!(c.version);
        }
    }
}

/// A step as the monitor protocol carries it.
pub fn proto_step(s: &OwnerStep) -> mason_protocol::OwnerStep {
    mason_protocol::OwnerStep {
        host: s.host.clone(),
        dir: s.dir.clone(),
        run: s.run.clone(),
        why: s.why.clone(),
        expect: s.expect.clone(),
    }
}

/// One step as a line or two of text.
pub fn step_text(i: usize, s: &OwnerStep) -> String {
    let mut t = format!("{}. on {}", i + 1, s.host);
    if !s.dir.is_empty() {
        t.push_str(&format!(" in {}", s.dir));
    }
    if s.run.is_empty() {
        t.push_str(&format!(", by hand: {}", s.why));
    } else {
        t.push_str(&format!(": {}\n   why: {}", s.run, s.why));
    }
    if !s.expect.is_empty() {
        t.push_str(&format!("\n   expect: {}", s.expect));
    }
    t
}

/// The first message of a steps chat: the card, the option and its steps, and what the agent may
/// do. Pure over its inputs.
pub fn seed_prompt(
    task: u64,
    card: &Card,
    option: usize,
    version: u32,
    steps: &[OwnerStep],
) -> String {
    let options: Vec<String> = card
        .options
        .iter()
        .enumerate()
        .map(|(i, o)| format!("{}. {}", i + 1, o.label))
        .collect();
    let label = card
        .options
        .get(option.wrapping_sub(1))
        .map_or("", |o| o.label.as_str());
    let steps: Vec<String> = steps
        .iter()
        .enumerate()
        .map(|(i, s)| step_text(i, s))
        .collect();
    format!(
        "MASON asked the owner a question about task #{task}, and the owner picked an option \
         whose answer needs them to do something on one of MASON's machines.\n\n\
         # The card\nAsk: {}\nWhy: {}\nOptions:\n{}\n\n\
         # The option the owner chose\nOption {option}: {label}\n\n\
         # Its steps (version {version})\n{}\n\n\
         # What I expect of you\nThe owner is carrying these steps out on the machines named and \
         will report what happens. You advise only: never run a command on the coordinator or a \
         node, and change no files. If a step is not quite right, or what the owner reports means \
         it must change, answer briefly and call revise_steps with option {option} and the whole \
         corrected list (hosts are `coordinator`, `any` or a registered node's name).",
        card.ask,
        card.why,
        options.join("\n"),
        steps.join("\n"),
    )
}

/// The option and card hash a steps session was opened for.
pub fn session_target(d: &Daemon, session: u64) -> Option<(usize, String)> {
    let first = d
        .store
        .owner_messages(session, 0)
        .ok()?
        .into_iter()
        .next()?;
    let rest = first.text.strip_prefix(OPENED)?;
    let (n, hash) = rest.split_once(", card ")?;
    let hash = hash.split(',').next()?.trim();
    Some((n.parse().ok()?, hash.to_string()))
}

/// The seed for a steps session's first turn, from the card as it stands.
pub fn seed_for_session(d: &Daemon, session: u64) -> Option<String> {
    let s = d.store.owner_session(session).ok()??;
    let task = TaskId(s.task?);
    let (option, hash) = session_target(d, session)?;
    let w = d.world().ok()?;
    let (card, now) = crate::attention::card_of(d, w.tasks.get(&task)?)?;
    if now != hash {
        return None;
    }
    let cur = current(d, task, &hash, &card, option)?;
    Some(seed_prompt(task.0, &card, option, cur.version, &cur.steps))
}

/// Open the steps chat for option `option` (1-based) of the card `task` waits on, or return the
/// one that is open.
pub fn open_session(
    d: &Arc<Daemon>,
    task: TaskId,
    option: usize,
    who: &str,
) -> Result<Value, (u16, String)> {
    let w = d.world().map_err(|e| (500, e.to_string()))?;
    let t = w
        .tasks
        .get(&task)
        .ok_or((404, format!("no task #{}", task.0)))?;
    let (card, hash) = crate::attention::card_of(d, t)
        .ok_or((409, format!("task #{} has no open question", task.0)))?;
    if option == 0 || option > card.options.len() {
        return Err((404, format!("the card has no option {option}")));
    }
    let cur = current(d, task, &hash, &card, option)
        .ok_or((409, format!("option {option} has no owner steps")))?;
    // An option that also opens a session: its help chat is that session.
    if let Some((diagnosis, act)) = crate::diagnose::help_action(d, t, option) {
        let (session, created) =
            crate::diagcause::open_help(d, task, &act, diagnosis, option, &hash, &card, &cur, who)?;
        let mut v = session_json(&session);
        v["option"] = json!(option);
        v["created"] = json!(created);
        v["version"] = json!(cur.version);
        v["steps"] = json!(cur.steps.iter().map(OwnerStep::to_json).collect::<Vec<_>>());
        return Ok(json!({"session": v}));
    }
    let existing = d
        .store
        .open_owner_sessions()
        .unwrap_or_default()
        .into_iter()
        .find(|s| {
            s.kind == KIND
                && s.task == Some(task.0)
                && session_target(d, s.id) == Some((option, hash.clone()))
        });
    let (session, created) = match existing {
        Some(s) => (s, false),
        None => {
            let account = d.account_of_task(t);
            let id = d
                .store
                .add_owner_session(Some(task.0), KIND, &account, who, now_ms())
                .map_err(|e| (500, e.to_string()))?;
            let _ = d.store.add_owner_message(
                id,
                "tool",
                &format!(
                    "{OPENED}{option}, card {hash}, steps version {}",
                    cur.version
                ),
                now_ms(),
            );
            crate::attention::intervene(
                d,
                "open_steps_session",
                Some(task),
                who,
                &option.to_string(),
                "",
            );
            d.poke();
            let s = d
                .store
                .owner_session(id)
                .ok()
                .flatten()
                .ok_or((500, "the session was not stored".to_string()))?;
            (s, true)
        }
    };
    let mut v = session_json(&session);
    v["option"] = json!(option);
    v["created"] = json!(created);
    v["version"] = json!(cur.version);
    v["steps"] = json!(cur.steps.iter().map(OwnerStep::to_json).collect::<Vec<_>>());
    Ok(json!({"session": v}))
}

/// `revise_steps` from a steps session's agent: validate, store the next version, and say so in
/// the transcript. The card's hash is not touched.
pub fn revise(d: &Arc<Daemon>, session: u64, args: &Value) -> Result<String, String> {
    let s = d
        .store
        .owner_session(session)
        .map_err(|e| e.to_string())?
        .ok_or("no such session")?;
    let target_of = |d: &Daemon| {
        if s.kind == KIND {
            session_target(d, session)
        } else {
            help_target(d, session).map(|h| (h.option, h.hash))
        }
    };
    if (s.kind != KIND && help_target(d, session).is_none()) || s.state == "ended" {
        return Err("this session is not an open steps chat".into());
    }
    let task = TaskId(s.task.ok_or("the session has no task")?);
    let (target, hash) = target_of(d).ok_or("the session does not name an option")?;
    let option = args["option"].as_u64().unwrap_or(0) as usize;
    if option != target {
        return Err(format!(
            "this chat is about option {target}; revise_steps names option {option}"
        ));
    }
    let w = d.world().map_err(|e| e.to_string())?;
    let t = w.tasks.get(&task).ok_or("the task is gone")?;
    let (_, now) = crate::attention::card_of(d, t).ok_or("the task has no open question now")?;
    if now != hash {
        return Err("the card has changed since this chat opened; open a new one".into());
    }
    let mut problems = vec![];
    let steps = card::parse_steps(args.get("steps"), "steps", &mut problems);
    for (i, s) in steps.iter().enumerate() {
        if s.run.is_empty() || card::prose_run(&s.run).is_some() {
            continue;
        }
        if let Some(why) = not_bash(&s.run) {
            problems.push(card::not_bash_problem(&format!("steps[{i}]"), &why));
        }
    }
    let nodes = node_names(d);
    problems.extend(card::unknown_hosts(&steps, &nodes, "steps"));
    problems.extend(card::node_step_gaps(&steps, &nodes, "steps"));
    if problems.is_empty() {
        problems.extend(env_problems(d, Some(task), &steps, "steps"));
    }
    if problems.is_empty() {
        problems.extend(ensure_branch(d, task, &steps));
    }
    if steps.is_empty() {
        problems.push("steps: at least one step".into());
    }
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    let why = args["why"].as_str().unwrap_or("").trim().to_string();
    let json_steps = json!(steps.iter().map(OwnerStep::to_json).collect::<Vec<_>>()).to_string();
    let version = d
        .store
        .add_step_version(
            task.0,
            &hash,
            option as u32,
            &json_steps,
            &why,
            Some(session),
            now_ms(),
        )
        .map_err(|e| e.to_string())?;
    let _ = d.store.add_owner_message(
        session,
        "tool",
        &format!("steps revised: option {option} is now version {version}: {why}"),
        now_ms(),
    );
    d.poke();
    Ok(format!(
        "stored as version {version} of option {option}'s steps; the owner sees it now"
    ))
}

/// End the steps chats of a task whose card was answered.
pub fn end_for_task(d: &Arc<Daemon>, task: TaskId) {
    for s in d.store.open_owner_sessions().unwrap_or_default() {
        let help = s.kind == crate::usersession::KIND_TASK && help_target(d, s.id).is_some();
        if (s.kind == KIND || help) && s.task == Some(task.0) {
            let _ = d
                .store
                .add_owner_message(s.id, "tool", "the question was answered", now_ms());
            let _ = crate::usersession::end(d, s.id, "");
        }
    }
}

/// The note for the waiting agent: what the owner did with the picked option's steps. `run` is
/// `{version, session?, steps: [{status, note?}]}`; `picked` is the option's 0-based index.
/// `Err` says what is wrong with it.
pub fn steps_run_note(
    d: &Daemon,
    task: TaskId,
    hash: &str,
    card: &Card,
    picked: usize,
    run: &Value,
) -> Result<String, String> {
    let option = picked + 1;
    let latest = current(d, task, hash, card, option).map_or(0, |c| c.version);
    let version = run["version"]
        .as_u64()
        .ok_or("steps_run.version: the version of the steps the owner followed")?
        as u32;
    if version > latest {
        return Err(format!(
            "steps_run.version: {version}, but option {option} is at version {latest}"
        ));
    }
    let steps = at_version(d, task, hash, card, option, version)
        .filter(|s| !s.is_empty())
        .ok_or(format!("option {option} has no owner steps"))?;
    let done = run["steps"]
        .as_array()
        .ok_or("steps_run.steps: a list with one {status, note?} per step")?;
    if done.len() > steps.len() {
        return Err(format!(
            "steps_run.steps: {} entries for {} steps",
            done.len(),
            steps.len()
        ));
    }
    let session = run["session"].as_u64().or_else(|| {
        d.store
            .step_versions(task.0, hash)
            .ok()?
            .into_iter()
            .rfind(|r| r.option as usize == option)
            .and_then(|r| r.session)
    });
    let mut lines = vec![format!(
        "Owner steps run (option {option}, version {version}{}):",
        match session {
            Some(s) => format!(", revised in steps session #{s}"),
            None => String::new(),
        }
    )];
    for (i, step) in steps.iter().enumerate() {
        let (status, note) = match done.get(i) {
            None => ("not reported".to_string(), String::new()),
            Some(x) => {
                let status = x["status"].as_str().unwrap_or_default();
                if !["done", "skipped", "changed", "pending"].contains(&status) {
                    return Err(format!(
                        "steps_run.steps[{i}].status: {status:?} is not done, skipped, changed or pending"
                    ));
                }
                let note = x["note"].as_str().unwrap_or_default().trim().to_string();
                if note.chars().count() > NOTE_MAX {
                    return Err(format!(
                        "steps_run.steps[{i}].note: at most {NOTE_MAX} characters"
                    ));
                }
                // `pending`: the owner sent the answer without ticking this step.
                let status = if status == "pending" {
                    "not ticked by the owner"
                } else {
                    status
                };
                (status.to_string(), note)
            }
        };
        let dir = if step.dir.is_empty() {
            String::new()
        } else {
            format!(" in {}", step.dir)
        };
        let note = if note.is_empty() {
            String::new()
        } else {
            format!(" Owner's note: {note}")
        };
        lines.push(format!(
            "{}. on {}{dir}: {} - {status}.{note}",
            i + 1,
            step.host,
            if step.run.is_empty() {
                &step.why
            } else {
                &step.run
            }
        ));
    }
    if let Some(text) = help_changes(d, task, hash, option) {
        lines.push(text);
    }
    Ok(lines.join("\n"))
}

/// What the option's help chat changed: its worktree's `git diff --stat`, and the branch for a
/// fresh base worktree. `None` when the option has no help chat.
fn help_changes(d: &Daemon, task: TaskId, hash: &str, option: usize) -> Option<String> {
    let (s, h) = d
        .store
        .open_owner_sessions()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.kind == crate::usersession::KIND_TASK && s.task == Some(task.0))
        .find_map(|s| {
            let h = help_target(d, s.id)?;
            (h.hash == hash && h.option == option).then_some((s, h))
        })?;
    let w = d.world().ok()?;
    let p = d.project(w.tasks.get(&task)?.project)?.clone();
    let (dir, against, place) = if h.base {
        let branch = format!("claude/diag-{}", h.diagnosis);
        (
            crate::diagcause::diag_worktree(d, h.diagnosis),
            p.base_ref(),
            format!(" on branch {branch}"),
        )
    } else {
        (
            p.worktree(&d.cfg, task.0),
            "HEAD".to_string(),
            String::new(),
        )
    };
    let stat = match mason_landing::git::run(&dir, &["diff", "--stat", &against]) {
        Ok(out) if out.trim().is_empty() => "no changes to tracked files".to_string(),
        Ok(out) => out.trim_end().to_string(),
        Err(e) => format!("its worktree could not be read: {e}"),
    };
    Some(format!("Help chat #{} changed{place}:\n{stat}", s.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seed_names_the_card_the_option_its_steps_and_the_rule() {
        let card = Card::from_json(&json!({
            "ask": "Fix the relay?", "why": "it is down",
            "options": [
                {"label": "Restart the relay on marmot", "recommended": true},
                {"label": "Leave it"}]
        }))
        .unwrap();
        let step = OwnerStep {
            host: "marmot".into(),
            dir: String::new(),
            run: "launchctl kickstart x".into(),
            why: "because".into(),
            expect: String::new(),
            ..Default::default()
        };
        let t = seed_prompt(7, &card, 1, 2, &[step]);
        assert!(t.contains("task #7") && t.contains("Fix the relay?"));
        assert!(t.contains("Option 1: Restart the relay on marmot"));
        assert!(t.contains("version 2") && t.contains("1. on marmot: launchctl kickstart x"));
        assert!(t.contains("advise only") && t.contains("revise_steps"));
    }

    fn step(run: &str) -> OwnerStep {
        OwnerStep {
            host: "any".into(),
            run: run.into(),
            why: "w".into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_shell_check_parses_and_does_not_run() {
        assert_eq!(not_bash("cd /x && ls\ncat <<'EOF'\n(\nEOF"), None);
        assert!(not_bash("Install a JDK (e.g. Temurin)").is_some());
        let t = step_text(0, &step(""));
        assert_eq!(t, "1. on any, by hand: w");
    }

    #[test]
    fn a_branch_is_named_only_by_its_whole_name() {
        let b = "mason/star/t364";
        for named in [
            "git push origin mason/star/t364",
            "git checkout mason/star/t364 && cargo test",
            "gh workflow run ci.yml --ref 'mason/star/t364'",
            "git log \"mason/star/t364\"",
            "git show mason/star/t364:README.md",
            "git log develop..mason/star/t364",
            "git diff mason/star/t364..develop",
            "git fetch origin refs/heads/mason/star/t364",
            "git checkout mason/star/t3641 mason/star/t364",
            "Check out mason/star/t364.",
        ] {
            assert!(names_branch(named, b), "{named}");
        }
        for other in [
            "git checkout mason/star/t3641",
            "git checkout mason/star/t364a",
            "git checkout mason/star/t364_old",
            "git checkout mason/star/t364-old",
            "git checkout mason/star/t364.bak",
            "git checkout mason/star/t364/x",
            "git checkout not-mason/star/t364",
        ] {
            assert!(!names_branch(other, b), "{other}");
        }
    }

    #[test]
    fn a_gh_step_must_name_its_repository() {
        let bad = gh_without_repo(&[step("gh run rerun 1 --failed")]);
        assert_eq!(bad.len(), 1);
        assert!(bad[0].contains("-R <owner>/<repo>"), "{bad:?}");
        for ok in [
            "gh run rerun 1 --failed -R o/r",
            "gh pr view 3 --repo o/r",
            "gh workflow run ci.yml --repo=o/r",
            "git status",
            "gh auth status",
            "cargo run -- gh run x",
        ] {
            assert!(gh_without_repo(&[step(ok)]).is_empty(), "{ok}");
        }
        // Any line of a multi-line step counts.
        assert_eq!(gh_without_repo(&[step("cd x\ngh release list")]).len(), 1);
    }
}
