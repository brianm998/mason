// SPDX-License-Identifier: GPL-3.0-or-later

//! An agent CLI that cannot be started is a fault in the setup, not in any task (s1287,
//! decision 1277).
//!
//! masond resolves each project's agent binary, in the environment its agents get (the daemon's
//! environment under the project's `agent_env`), at start, at register and reload, before a
//! launch and on every pass of the definition watcher. While it cannot be executed the project
//! is **held**: its queued tasks are not claimed, a step already claimed waits before its
//! launch, no diagnosis session starts, and one needs-you notice names the registration file
//! and the key to set.
//!
//! A project lists the adapters its steps may run on (`agents`). Each is resolved on its own: the
//! project is held only when **none** of them can be started. An adapter that cannot start while
//! another can raises one quiet notice and is left out of the proxy request, so the tasks run on
//! the others. An adapter with no `<adapter>_bin` and no bare name on the PATH borrows the
//! binary another registered project uses for it ([`for_account`]).
//!
//! A launch that ends in the step host's `failed to start` puts the project on the same hold.
//! A file that looks executable can still fail that way, so that hold is not lifted by looking
//! again: it takes a reload, or a binary that has changed since the failure.

use crate::config::{ProjectCfg, Provider};
use crate::daemon::Daemon;
use mason_core::{Activity, ProjectId, State, Task, WaitReason};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Instant, SystemTime};

/// The binary a project's agent steps run: which key names it, and what it is run as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    /// `claude`, `codex` or `opencode`: the name looked up on `PATH` when the key is not set.
    pub cli: &'static str,
    /// `claude_bin`, `codex_bin` or `opencode_bin`.
    pub key: &'static str,
    pub program: PathBuf,
}

pub fn wanted(p: &ProjectCfg) -> Wanted {
    wanted_for(p, p.agent().provider)
}

/// [`wanted`] for one adapter of the project's `agents`.
pub fn wanted_for(p: &ProjectCfg, adapter: Provider) -> Wanted {
    let d = crate::adapter_registry::desc(adapter);
    let (cli, key, set) = (d.name, d.bin_key, (d.bin)(p));
    Wanted {
        cli,
        key,
        program: set.unwrap_or_else(|| PathBuf::from(cli)),
    }
}

/// The binary a project supplies for an account, and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub program: PathBuf,
    /// For example `claude_bin of project mason`.
    pub from: String,
    /// Other projects of the adapter that name a different binary: `project: path`.
    pub others: Vec<String>,
}

/// The agent binary `acct`'s sessions use, from the registered projects as a step resolves it
/// ([`wanted`], a bare name on the project's `agent_env` PATH). Projects of the account's
/// adapter are tried pinned to it (`account`), then listing it (`accounts`), then the rest, each
/// group by project name; one whose binary cannot be found is skipped.
pub fn for_account(projects: &[ProjectCfg], acct: &crate::providers::Account) -> Option<Pick> {
    let refs: Vec<&ProjectCfg> = projects.iter().collect();
    for_account_refs(&refs, acct)
}

/// [`for_account`] over projects held by reference.
pub fn for_account_refs(
    projects: &[&ProjectCfg],
    acct: &crate::providers::Account,
) -> Option<Pick> {
    let mut found: Vec<(u8, &ProjectCfg, Wanted, PathBuf)> = vec![];
    for p in projects {
        let p: &ProjectCfg = p;
        let a = p.agent();
        if !a.adapters().contains(&acct.adapter) {
            continue;
        }
        let rank = if a.account.as_deref() == Some(&acct.name) {
            0
        } else if a.accounts.contains(&acct.name) {
            1
        } else {
            2
        };
        let w = wanted_for(p, acct.adapter);
        let program = if w.program.is_absolute() || w.program.components().count() > 1 {
            w.program.clone()
        } else if let Ok(f) = resolve(&w.program, agent_path(p).as_deref(), &p.path) {
            f
        } else {
            continue;
        };
        found.push((rank, p, w, program));
    }
    found.sort_by(|a, b| (a.0, &a.1.id).cmp(&(b.0, &b.1.id)));
    let (_, p, w, program) = found.first()?.clone();
    let others = found[1..]
        .iter()
        .filter(|f| f.3 != program)
        .map(|f| format!("{}: {}", f.1.id, f.3.display()))
        .collect();
    let from = if (crate::adapter_registry::desc(acct.adapter).bin)(p).is_some() {
        format!("{} of project {}", w.key, p.id)
    } else {
        format!("`{}` on the PATH of project {}", w.cli, p.id)
    };
    Some(Pick {
        program,
        from,
        others,
    })
}

/// The `PATH` the project's agents get: its `agent_env`'s, else this process's.
fn agent_path(p: &ProjectCfg) -> Option<OsString> {
    p.agent_env
        .iter()
        .rev()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| OsString::from(v))
        .or_else(|| std::env::var_os("PATH"))
}

/// Why `file` cannot be executed, if it cannot: it is missing, is not an executable file, or
/// is a script whose interpreter is neither.
fn not_runnable(file: &Path) -> Option<String> {
    let Ok(meta) = std::fs::metadata(file) else {
        return Some(format!("{} does not exist", file.display()));
    };
    if !meta.is_file() || !mason_platform::fs::is_executable(&meta, file) {
        return Some(format!("{} is not an executable file", file.display()));
    }
    if cfg!(unix) {
        let mut head = [0u8; 256];
        let n = std::fs::File::open(file)
            .and_then(|mut f| f.read(&mut head))
            .unwrap_or(0);
        if let Some(rest) = head[..n].strip_prefix(b"#!") {
            let line = rest.split(|b| *b == b'\n').next().unwrap_or_default();
            let line = String::from_utf8_lossy(line);
            if let Some(interp) = line.split_whitespace().next() {
                let ok = std::fs::metadata(interp)
                    .is_ok_and(|m| mason_platform::fs::is_executable(&m, Path::new(interp)));
                if interp.starts_with('/') && !ok {
                    return Some(format!(
                        "{} is a script whose interpreter {interp} cannot be executed",
                        file.display()
                    ));
                }
            }
        }
    }
    None
}

/// The file `program` starts, looked for as the launch would: a name with no directory on
/// `path`, any other path as it is (a relative one from `base`).
pub fn resolve(program: &Path, path: Option<&OsStr>, base: &Path) -> Result<PathBuf, String> {
    if program.components().count() > 1 || program.is_absolute() {
        let file = base.join(program);
        return match not_runnable(&file) {
            None => Ok(file),
            Some(why) => Err(why),
        };
    }
    let mut first_bad = None;
    for dir in path.map(std::env::split_paths).into_iter().flatten() {
        let mut file = dir.join(program);
        if cfg!(windows) && !file.is_file() {
            file.set_extension("exe");
        }
        if !file.is_file() {
            continue;
        }
        match not_runnable(&file) {
            None => return Ok(file),
            Some(why) => first_bad = first_bad.or(Some(why)),
        }
    }
    Err(first_bad
        .unwrap_or_else(|| format!("`{}` is not on the PATH the agents get", program.display())))
}

/// What the project's agent resolves to in this process's environment.
pub fn resolve_for(p: &ProjectCfg) -> Result<PathBuf, String> {
    resolve(&wanted(p).program, agent_path(p).as_deref(), &p.path)
}

/// What one adapter of the project resolves to: the file, and the binary to launch instead of
/// the project's own key when it was borrowed from another project.
type Found = (PathBuf, Option<PathBuf>);

/// Resolve `adapter` for `p`: its own key or bare name first, else the binary another
/// registered project uses for the adapter. The error is the project's own.
pub(crate) fn resolve_adapter(
    p: &ProjectCfg,
    adapter: Provider,
    peers: &[&ProjectCfg],
) -> Result<Found, String> {
    let w = wanted_for(p, adapter);
    match resolve(&w.program, agent_path(p).as_deref(), &p.path) {
        Ok(f) => Ok((f, None)),
        Err(why) => {
            // Only an unset key borrows: a file the project names is its own to fix.
            if (crate::adapter_registry::desc(adapter).bin)(p).is_none() {
                let others: Vec<&ProjectCfg> =
                    peers.iter().copied().filter(|q| q.id != p.id).collect();
                let acct = crate::providers::Account::plain(
                    "",
                    adapter,
                    crate::providers::Billing::Subscription,
                );
                if let Some(pick) = for_account_refs(&others, &acct) {
                    return Ok((pick.program.clone(), Some(pick.program)));
                }
            }
            Err(why)
        }
    }
}

/// The file a launch failed on, as it was then.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    file: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

fn seen(file: &Path) -> Option<Seen> {
    let m = std::fs::metadata(file).ok()?;
    Some(Seen {
        file: file.to_path_buf(),
        len: m.len(),
        modified: m.modified().ok(),
    })
}

#[derive(Clone, Debug)]
struct Hold {
    why: String,
    /// Set when a launch failed: only a change to this file, or a reload, lifts the hold.
    failed_on: Option<Option<Seen>>,
    /// A transient launch failure (EAGAIN, EMFILE, ETXTBSY, a missing working directory): the
    /// hold lifts at this time and one launch probes.
    retry_at: Option<Instant>,
}

/// How long a transient launch failure holds the project before one launch probes again.
pub const TRANSIENT_HOLD: std::time::Duration = std::time::Duration::from_secs(600);

/// Does the step host's account of a failed launch say the program itself cannot run (not
/// found, not executable, wrong format)? Only these hold the project until the binary changes.
pub fn permanent_launch_failure(said: &str) -> bool {
    let s = said.to_lowercase();
    [
        "os error 2)",
        "os error 13)",
        "os error 8)",
        "no such file",
        "permission denied",
        "exec format error",
    ]
    .iter()
    .any(|m| s.contains(m))
}

/// The held adapters of one daemon: one entry per project and adapter. A project is held when
/// all of its adapters are.
#[derive(Default)]
pub struct Holds {
    held: Mutex<HashMap<(ProjectId, &'static str), Hold>>,
    borrowed: Mutex<HashMap<(ProjectId, &'static str), PathBuf>>,
    /// The last readiness of each allowed (project, adapter) pair that is failing (task 3151).
    gaps: Mutex<HashMap<(ProjectId, &'static str), Vec<String>>>,
}

type HeldMap = HashMap<(ProjectId, &'static str), Hold>;

impl Holds {
    fn lock(&self) -> std::sync::MutexGuard<'_, HeldMap> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Look at every adapter of `p` now and update the holds. `forget` (a reload, a register)
    /// drops what an earlier launch said. `true` when the project is held afterwards: none of
    /// its adapters can be started.
    pub(crate) fn look(
        &self,
        pid: ProjectId,
        p: &ProjectCfg,
        forget: bool,
        peers: &[&ProjectCfg],
    ) -> bool {
        let adapters = p.agent().adapters();
        let found: Vec<_> = adapters
            .iter()
            .map(|a| (a.name(), resolve_adapter(p, *a, peers)))
            .collect();
        let mut held = self.lock();
        let mut borrowed = self.borrowed.lock().unwrap_or_else(|e| e.into_inner());
        let listed =
            |k: &(ProjectId, &'static str)| k.0 != pid || adapters.iter().any(|a| a.name() == k.1);
        if forget {
            held.retain(|k, _| k.0 != pid);
        }
        held.retain(|k, _| listed(k));
        borrowed.retain(|k, _| listed(k));
        let mut all_held = !found.is_empty();
        for (name, r) in found {
            let key = (pid, name);
            let stays = match r {
                Err(why) => {
                    borrowed.remove(&key);
                    if held.get(&key).is_none_or(|h| h.failed_on.is_none()) {
                        held.insert(
                            key,
                            Hold {
                                why,
                                failed_on: None,
                                retry_at: None,
                            },
                        );
                    }
                    true
                }
                Ok((file, over)) => {
                    match over {
                        Some(o) => borrowed.insert(key, o),
                        None => borrowed.remove(&key),
                    };
                    let probing = held
                        .get(&key)
                        .and_then(|h| h.retry_at)
                        .is_some_and(|t| Instant::now() >= t);
                    let stays = !probing
                        && held
                            .get(&key)
                            .and_then(|h| h.failed_on.as_ref())
                            .is_some_and(|then| *then == seen(&file));
                    if !stays {
                        held.remove(&key);
                    }
                    stays
                }
            };
            all_held &= stays;
        }
        all_held
    }

    /// Why the project is held: every adapter it lists is, and this says why each is.
    fn why(&self, pid: ProjectId, adapters: &[Provider]) -> Option<String> {
        let held = self.lock();
        let parts: Vec<(&str, &str)> = adapters
            .iter()
            .map(|a| {
                held.get(&(pid, a.name()))
                    .map(|h| (a.name(), h.why.as_str()))
            })
            .collect::<Option<_>>()?;
        match parts.as_slice() {
            [] => None,
            [(_, w)] => Some((*w).to_string()),
            many => Some(
                many.iter()
                    .map(|(a, w)| format!("{a}: {w}"))
                    .collect::<Vec<_>>()
                    .join("; "),
            ),
        }
    }

    fn adapter_why(&self, pid: ProjectId, adapter: Provider) -> Option<String> {
        self.lock()
            .get(&(pid, adapter.name()))
            .map(|h| h.why.clone())
    }

    /// The adapters of `list` that can be started; all of them when none can (the project is
    /// held then, and nothing is narrowed).
    pub(crate) fn startable(&self, pid: ProjectId, list: Vec<Provider>) -> Vec<Provider> {
        let held = self.lock();
        let ok: Vec<Provider> = list
            .iter()
            .copied()
            .filter(|a| !held.contains_key(&(pid, a.name())))
            .collect();
        if ok.is_empty() {
            list
        } else {
            ok
        }
    }

    /// The quiet notices of a project that is not held whole: one per adapter that cannot start.
    pub(crate) fn adapter_notices(
        &self,
        pid: ProjectId,
        p: &ProjectCfg,
        file: &Path,
    ) -> Vec<(String, String, String)> {
        let adapters = p.agent().adapters();
        let ok: Vec<Provider> = {
            let held = self.lock();
            adapters
                .iter()
                .copied()
                .filter(|a| !held.contains_key(&(pid, a.name())))
                .collect()
        };
        let mut out = vec![];
        for a in &adapters {
            if !ok.is_empty() && !ok.contains(a) {
                if let Some(why) = self.adapter_why(pid, *a) {
                    let w = wanted_for(p, *a);
                    out.push((
                        format!("agent-bin:{}:{}", p.id, w.cli),
                        "notice".to_string(),
                        format!(
                            "{id}: {cli} cannot start ({why}); tasks run on {others}. Set `{key}` \
                             in {file} to a `{cli}` that masond can run, then \
                             `mason project reload --project {id}`",
                            id = p.id,
                            cli = w.cli,
                            key = w.key,
                            others = ok.iter().map(|o| o.name()).collect::<Vec<_>>().join(", "),
                            file = file.display(),
                        ),
                    ));
                }
            }
        }
        out
    }
}

/// Look at one project's agent binaries now. `true` when it is held.
pub fn check(d: &Daemon, pid: ProjectId) -> bool {
    d.project(pid)
        .is_some_and(|p| d.agent_holds.look(pid, p, false, &d.registered()))
}

/// Look at every project's agent binaries, and let claims go where a hold has lifted.
pub fn check_all(d: &Daemon) {
    let peers = d.registered();
    for (pid, p) in d.projects() {
        d.agent_holds.look(pid, p, false, &peers);
    }
    refresh_gaps(d);
}

/// Why the project is held (none of its adapters can start), as the last look found it. Does
/// not touch the disk.
pub fn why(d: &Daemon, pid: ProjectId) -> Option<String> {
    let adapters = d.project(pid)?.agent().adapters();
    d.agent_holds.why(pid, &adapters)
}

/// The adapters of `list` the project can start now.
pub fn startable(d: &Daemon, pid: ProjectId, list: Vec<Provider>) -> Vec<Provider> {
    d.agent_holds.startable(pid, list)
}

/// The binary borrowed from another project for this adapter, if the project has none of its own.
pub fn borrowed(d: &Daemon, pid: ProjectId, adapter: Provider) -> Option<PathBuf> {
    d.agent_holds
        .borrowed
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(pid, adapter.name()))
        .cloned()
}

/// Does the project's current definition have an agent step? A project of commands only
/// needs no agent, so nothing of it is held.
fn uses_agent(d: &Daemon, pid: ProjectId) -> bool {
    d.current_def(pid)
        .steps
        .iter()
        .any(|s| s.kind == mason_definition::StepType::Agent)
}

/// Is the project's queue held back for its agent binary?
pub fn holds_claims(d: &Daemon, pid: ProjectId) -> bool {
    why(d, pid).is_some() && uses_agent(d, pid)
}

/// The start of the step host's message when the CLI could not be started, as a crash's
/// detail carries it (exit status 127, no result).
const FAILED_TO_START: &str =
    "the CLI exited with status 127 and no result; stderr: step-host: failed to start ";

/// What the step host said, when a session's crash says its CLI could not be started.
pub fn failed_to_start(detail: &str) -> Option<&str> {
    let rest = detail.strip_prefix(FAILED_TO_START)?;
    Some(rest.lines().next().unwrap_or(rest).trim())
}

/// [`failed_to_start`] of the way a step ended.
pub fn could_not_start(end: &mason_adapters::runner::StepEnd) -> Option<&str> {
    use mason_adapters::runner::{FailReason, StepEnd};
    match end {
        StepEnd::Failed(FailReason::Crash { detail }) => failed_to_start(detail),
        _ => None,
    }
}

/// A launch for `pid` ended in `failed to start`: hold the project.
pub fn launch_failed(d: &Daemon, pid: ProjectId, said: &str) {
    let Some(p) = d.project(pid) else { return };
    let peers = d.registered();
    let agent = p.agent();
    // The adapter whose program the message names; the preferred one when it names none.
    let adapter = agent
        .adapters()
        .into_iter()
        .find(|a| {
            resolve_adapter(p, *a, &peers)
                .ok()
                .is_some_and(|(f, _)| said.contains(&*f.to_string_lossy()))
        })
        .unwrap_or(agent.provider);
    let on = resolve_adapter(p, adapter, &peers)
        .ok()
        .and_then(|(f, _)| seen(&f));
    // The program is there and the failure is not about it (a missing working directory is
    // ENOENT too): transient all the same.
    let transient = !permanent_launch_failure(said) || on.is_some();
    tracing::warn!(project = %p.id, "the agent CLI failed to start, the project is held: {said}");
    d.agent_holds.lock().insert(
        (pid, adapter.name()),
        Hold {
            why: format!("a launch failed to start {said}"),
            failed_on: Some(on),
            retry_at: transient.then(|| Instant::now() + TRANSIENT_HOLD),
        },
    );
    d.poke();
}

const WAIT: &str = "Held: the agent CLI cannot be started";

/// What a held project's tasks say they wait for.
pub fn wait_sentence(why: &str) -> String {
    format!("{WAIT} ({why})")
}

/// Is `t` going nowhere only because of its project's agent CLI: queued in a held project, or
/// a step waiting to launch?
pub fn is_waiting(d: &Daemon, t: &Task) -> bool {
    match &t.activity {
        Activity::Waiting(WaitReason::Slot) => {
            t.state == State::Queued && holds_claims(d, t.project)
        }
        Activity::Waiting(WaitReason::On(on)) => {
            on.starts_with(WAIT) && why(d, t.project).is_some()
        }
        _ => false,
    }
}

/// What this daemon's environment resolves every project's agent to, as `mason doctor` asks.
pub fn report(d: &Daemon) -> Value {
    let list: Vec<Value> = d
        .projects()
        .into_iter()
        .map(|(pid, p)| {
            let w = wanted(p);
            let found = resolve_for(p);
            let peers = d.registered();
            let adapters: Vec<Value> = p
                .agent()
                .adapters()
                .into_iter()
                .map(|a| {
                    let aw = wanted_for(p, a);
                    let r = resolve_adapter(p, a, &peers);
                    json!({
                        "adapter": aw.cli,
                        "key": aw.key,
                        "binary": r.as_ref().ok().map(|f| f.0.display().to_string()),
                        "borrowed": r.as_ref().ok().is_some_and(|f| f.1.is_some()),
                        "error": r.err(),
                        "held": d.agent_holds.adapter_why(pid, a),
                    })
                })
                .collect();
            json!({
                "adapters": adapters,
                "project": p.id,
                "cli": w.cli,
                "key": w.key,
                "binary": found.as_ref().ok().map(|f| f.display().to_string()),
                "error": found.err(),
                "held": why(d, pid),
                "needs_agent": uses_agent(d, pid),
            })
        })
        .collect();
    json!({"projects": list})
}

/// `agent-bin:<project>`: one notice for each held project.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let mut quiet = vec![];
    let list = d
        .projects()
        .into_iter()
        .filter_map(|(pid, p)| {
            let file = d
                .cfg
                .config_dir
                .join("projects")
                .join(format!("{}.toml", p.id));
            if !uses_agent(d, pid) {
                return None;
            }
            let Some(why) = why(d, pid) else {
                quiet.extend(d.agent_holds.adapter_notices(pid, p, &file));
                return None;
            };
            let w = wanted(p);
            let keys = p
                .agent()
                .adapters()
                .into_iter()
                .map(|a| wanted_for(p, a).key)
                .collect::<Vec<_>>()
                .join("`, `");
            Some((
                format!("agent-bin:{}", p.id),
                "needs_you".to_string(),
                format!(
                    "{id}: the agent CLI cannot be started: {why}. Its tasks are held. Set `{key}` \
                     in {file} to a `{cli}` that masond can run, then \
                     `mason project reload --project {id}`",
                    id = p.id,
                    key = keys,
                    cli = w.cli,
                    file = file.display(),
                ),
            ))
        })
        .collect::<Vec<_>>();
    let mut list = list;
    list.extend(quiet);
    list.extend(gap_notices(d));
    list
}

/// Whether one adapter can serve one project (task 3151).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pair {
    /// Every check passed.
    Ready,
    /// The project's `agents_deny` (or the daemon's `[agents] deny`) names it: not a gap.
    Denied,
    /// Allowed, but not in the project's `agents` now (an explicit list leaves it out, or the
    /// default set skipped it for want of an account): not a gap, said why.
    Idle(String),
    /// Each thing to fix.
    Failing(Vec<String>),
}

impl Pair {
    /// One line for a table cell or a doctor finding.
    pub fn text(&self) -> String {
        match self {
            Pair::Ready => "ready".into(),
            Pair::Denied => "denied".into(),
            Pair::Idle(why) => format!("not used ({why})"),
            Pair::Failing(v) => format!("FAILING: {}", v.join("; ")),
        }
    }
}

/// Run the readiness checks for `adapter` on project `p`: the CLI resolves (its own key, the
/// PATH, or another project's binary), an account serves it, the egress allowlist has the API
/// host, and the tier mapping files are good. Whether the project's skills load for the adapter
/// and whether the definition's steps map are not checked here: a tier with no row runs on the
/// CLI's own default model, which is usable.
pub fn pair_readiness(
    p: &ProjectCfg,
    adapter: Provider,
    peers: &[&ProjectCfg],
    accounts: &[crate::providers::Account],
    config_dir: &Path,
) -> Pair {
    let ag = p.agent();
    if ag.agents_deny.contains(&adapter) {
        return Pair::Denied;
    }
    if !ag.adapters().contains(&adapter) {
        let why = if ag.agents_explicit {
            "not in `agents`"
        } else {
            "no account serves it"
        };
        return Pair::Idle(why.into());
    }
    let d = crate::adapter_registry::desc(adapter);
    let mut bad = vec![];
    if let Err(e) = resolve_adapter(p, adapter, peers) {
        bad.push(format!(
            "`{}` cannot be run ({e}); set `{}`",
            d.name, d.bin_key
        ));
    }
    if !accounts
        .iter()
        .any(|a| a.adapter == adapter && (ag.accounts.is_empty() || ag.accounts.contains(&a.name)))
    {
        bad.push(format!("no account in providers.toml serves `{}`", d.name));
    }
    if let Some(list) = &ag.network_allow {
        if !mason_adapters::egress::decide(d.default_host, 443, list) {
            bad.push(format!(
                "the network allowlist lacks {}; add it to `network_hosts`",
                d.default_host
            ));
        }
    }
    let e = crate::tiermap::effective(config_dir, adapter, &p.overlay_text);
    bad.extend(e.problems);
    if bad.is_empty() {
        Pair::Ready
    } else {
        Pair::Failing(bad)
    }
}

/// The project against every registered adapter, in registry order.
pub fn matrix(
    p: &ProjectCfg,
    peers: &[&ProjectCfg],
    accounts: &[crate::providers::Account],
    config_dir: &Path,
) -> Vec<(Provider, Pair)> {
    crate::adapter_registry::ADAPTERS
        .iter()
        .map(|a| {
            let prov = Provider::from_registered(a.name);
            (prov, pair_readiness(p, prov, peers, accounts, config_dir))
        })
        .collect()
}

/// Look at every project against every adapter and keep what fails. Run at start and whenever
/// the projects or their definitions are read again.
pub fn refresh_gaps(d: &Daemon) {
    let peers = d.registered();
    let accounts = d.accounts.get();
    let mut now = HashMap::new();
    for (pid, p) in d.projects() {
        for (a, pair) in matrix(p, &peers, accounts, &d.cfg.config_dir) {
            if let Pair::Failing(v) = pair {
                now.insert((pid, a.name()), v);
            }
        }
    }
    *d.agent_holds.gaps.lock().unwrap_or_else(|e| e.into_inner()) = now;
}

/// `provider-gap:<project>:<adapter>`: one notice for each failing pair. Never holds anything.
pub fn gap_notices(d: &Daemon) -> Vec<(String, String, String)> {
    let gaps = d.agent_holds.gaps.lock().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<(String, String, String)> = d
        .projects()
        .into_iter()
        .flat_map(|(pid, p)| {
            gaps.iter()
                .filter(move |((q, _), _)| *q == pid)
                .map(|((_, a), v)| {
                    (
                        format!("provider-gap:{}:{a}", p.id),
                        "notice".to_string(),
                        format!(
                            "{}: provider {a} does not work here: {}. This is a MASON bug unless \
                             you mean to turn the provider off: then list it in `agents_deny` \
                             (project file) or `[agents] deny` (daemon.toml). Tasks run on the \
                             project's other providers meanwhile",
                            p.id,
                            v.join("; ")
                        ),
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect();
    out.sort();
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn proj(id: &str, extra: &str) -> ProjectCfg {
        let text = format!("path = \"/tmp\"\nbase = \"main\"\ntest = \"true\"\n{extra}\n");
        crate::config::parse_project(id, &text).unwrap()
    }

    fn acct(name: &str) -> crate::providers::Account {
        crate::providers::Account::plain(
            name,
            crate::config::Provider::Claude,
            crate::providers::Billing::Subscription,
        )
    }

    #[test]
    fn a_pinned_project_beats_a_listing_one_beats_any_and_a_disagreement_is_named() {
        let ps = [
            proj("a", "claude_bin = \"/x/any\""),
            proj("b", "claude_bin = \"/x/listed\"\naccounts = [\"work\"]"),
            proj("c", "claude_bin = \"/x/pinned\"\naccount = \"work\""),
            proj("d", "claude_bin = \"/x/pinned\"\naccount = \"other\""),
            // A PATH with no `claude`, whatever the machine running the test has installed.
            proj(
                "e",
                "provider = \"codex\"\ncodex_bin = \"/x/codex\"\n[agent_env]\nPATH = \"/x/none\"",
            ),
        ];
        let got = for_account(&ps, &acct("work")).unwrap();
        assert_eq!(got.program, PathBuf::from("/x/pinned"));
        assert_eq!(got.from, "claude_bin of project c");
        assert_eq!(got.others, vec!["b: /x/listed", "a: /x/any"]);
        let one = for_account(&ps[..1], &acct("work")).unwrap();
        assert_eq!(one.program, PathBuf::from("/x/any"));
        assert!(one.others.is_empty());
        assert_eq!(for_account(&ps[4..], &acct("work")), None);
        assert_eq!(for_account(&[], &acct("work")), None);
    }

    fn file(dir: &Path, name: &str, text: &str, mode: u32) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        p
    }

    #[test]
    fn a_name_is_looked_for_on_the_path_it_is_given_and_a_path_as_it_is() {
        let t = tempfile::tempdir().unwrap();
        let bin = file(t.path(), "claude", "#!/bin/sh\n", 0o755);
        let path = t.path().as_os_str();
        let at = |program: &str, path: Option<&OsStr>| resolve(Path::new(program), path, t.path());
        assert_eq!(at("claude", Some(path)), Ok(bin.clone()));
        assert_eq!(at(bin.to_str().unwrap(), None), Ok(bin.clone()));
        assert_eq!(at("./claude", None), Ok(t.path().join("./claude")));
        let e = at("claude", Some(OsStr::new("/nonexistent"))).unwrap_err();
        assert!(e.contains("not on the PATH"), "{e}");
        assert!(at("/nonexistent/claude", Some(path))
            .unwrap_err()
            .contains("does not exist"));
    }

    #[test]
    fn a_file_without_the_bit_or_without_its_interpreter_cannot_be_run() {
        let t = tempfile::tempdir().unwrap();
        let plain = file(t.path(), "plain", "x", 0o644);
        let broken = file(t.path(), "broken", "#!/nonexistent/node\n", 0o755);
        let e = resolve(&plain, None, t.path()).unwrap_err();
        assert!(e.contains("not an executable file"), "{e}");
        let e = resolve(&broken, None, t.path()).unwrap_err();
        assert!(e.contains("/nonexistent/node"), "{e}");
        assert!(resolve(t.path(), None, t.path()).is_err(), "a directory");
    }

    #[test]
    fn only_a_missing_or_unrunnable_program_is_a_permanent_launch_failure() {
        assert!(permanent_launch_failure(
            "\"/x/claude\": No such file or directory (os error 2)"
        ));
        assert!(permanent_launch_failure(
            "x: Permission denied (os error 13)"
        ));
        assert!(!permanent_launch_failure(
            "x: Resource temporarily unavailable (os error 35)"
        ));
        assert!(!permanent_launch_failure(
            "x: Too many open files (os error 24)"
        ));
        assert!(!permanent_launch_failure("x: Text file busy (os error 26)"));
    }

    #[test]
    fn only_the_step_hosts_failure_to_start_counts_as_one() {
        let d = format!("{FAILED_TO_START}\"/x/claude\": No such file or directory (os error 2)");
        assert!(failed_to_start(&d).unwrap().starts_with("\"/x/claude\""));
        for other in [
            "the CLI exited with status 127 and no result; stderr: sh: claude: not found",
            "the CLI exited with status 1 and no result; stderr: step-host: failed to start x",
            "step-host: failed to start",
        ] {
            assert_eq!(failed_to_start(other), None, "{other}");
        }
    }

    const BOTH: &str =
        "agents = [\"claude\", \"codex\"]\nagents_ack = [\"codex-without-guard-hook\"]\n";

    fn both(id: &str, bins: &str, path: &Path) -> ProjectCfg {
        proj(
            id,
            &format!("{BOTH}{bins}\n[agent_env]\nPATH = \"{}\"\n", path.display()),
        )
    }

    #[test]
    fn one_adapter_missing_does_not_hold_project() {
        let t = tempfile::tempdir().unwrap();
        let codex = file(t.path(), "codex", "#!/bin/sh\n", 0o755);
        let empty = t.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        let p = both("w", &format!("codex_bin = \"{}\"", codex.display()), &empty);
        let holds = Holds::default();
        let pid = ProjectId(1);
        assert!(!holds.look(pid, &p, false, &[&p]), "codex can serve it");
        let list = p.agent().adapters();
        assert_eq!(holds.why(pid, &list), None);
        assert_eq!(holds.startable(pid, list), vec![Provider::Codex]);
        let n = holds.adapter_notices(pid, &p, Path::new("/c/w.toml"));
        assert_eq!(n.len(), 1, "{n:?}");
        assert_eq!(n[0].1, "notice");
        assert!(n[0].2.contains("claude cannot start"), "{}", n[0].2);
        assert!(n[0].2.contains("tasks run on codex"), "{}", n[0].2);
        assert!(n[0].2.contains("claude_bin"), "{}", n[0].2);
    }

    #[test]
    fn all_adapters_missing_holds_project() {
        let t = tempfile::tempdir().unwrap();
        let p = both("w", "", t.path());
        let holds = Holds::default();
        let pid = ProjectId(1);
        assert!(holds.look(pid, &p, false, &[&p]));
        let why = holds.why(pid, &p.agent().adapters()).unwrap();
        assert!(why.contains("claude:") && why.contains("codex:"), "{why}");
        // Nothing is narrowed, and no quiet notice: the needs-you one covers it.
        assert_eq!(holds.startable(pid, p.agent().adapters()).len(), 2);
        assert!(holds.adapter_notices(pid, &p, Path::new("/c")).is_empty());
    }

    #[test]
    fn unset_bin_borrows_other_projects_binary() {
        let t = tempfile::tempdir().unwrap();
        let claude = file(t.path(), "claude", "#!/bin/sh\n", 0o755);
        let empty = t.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        let mine = proj(
            "mine",
            &format!(
                "provider = \"claude\"\n[agent_env]\nPATH = \"{}\"\n",
                empty.display()
            ),
        );
        let other = proj("other", &format!("claude_bin = \"{}\"", claude.display()));
        let (f, over) = resolve_adapter(&mine, Provider::Claude, &[&mine, &other]).unwrap();
        assert_eq!(f, claude);
        assert_eq!(over, Some(claude.clone()));
        assert!(resolve_adapter(&mine, Provider::Claude, &[&mine]).is_err());
        // A key the project sets itself is its own to fix.
        let keyed = proj("keyed", "claude_bin = \"/nonexistent/claude\"");
        assert!(resolve_adapter(&keyed, Provider::Claude, &[&keyed, &other]).is_err());
        let holds = Holds::default();
        assert!(!holds.look(ProjectId(1), &mine, false, &[&mine, &other]));
        assert_eq!(
            holds
                .borrowed
                .lock()
                .unwrap()
                .get(&(ProjectId(1), "claude")),
            Some(&claude)
        );
    }

    #[test]
    fn adapter_hold_lifts_when_binary_appears() {
        let t = tempfile::tempdir().unwrap();
        let p = both("w", "", t.path());
        let holds = Holds::default();
        let pid = ProjectId(1);
        assert!(holds.look(pid, &p, false, &[&p]));
        file(t.path(), "codex", "#!/bin/sh\n", 0o755);
        assert!(!holds.look(pid, &p, false, &[&p]), "codex is there now");
        assert_eq!(
            holds.startable(pid, p.agent().adapters()),
            vec![Provider::Codex]
        );
        file(t.path(), "claude", "#!/bin/sh\n", 0o755);
        assert!(!holds.look(pid, &p, false, &[&p]));
        assert_eq!(holds.startable(pid, p.agent().adapters()).len(), 2);
        assert!(holds.adapter_notices(pid, &p, Path::new("/c")).is_empty());
    }

    fn accts_for(names: &[&'static str]) -> Vec<crate::providers::Account> {
        names
            .iter()
            .map(|n| {
                let a = Provider::from_registered(n);
                crate::providers::Account::plain(n, a, crate::adapter_registry::desc(a).billing[0])
            })
            .collect()
    }

    #[test]
    fn readiness_flags_each_failing_pair() {
        let t = tempfile::tempdir().unwrap();
        file(t.path(), "claude", "#!/bin/sh\n", 0o755);
        let cfg = tempfile::tempdir().unwrap();
        // claude is fine; codex has no binary and no account; the allowlist lacks its host.
        let p = both(
            "w",
            "sandbox = \"sandbox-exec\"\nnetwork = \"allowlist\"\nnetwork_hosts = [\"api.anthropic.com\"]\n",
            t.path(),
        );
        let accts = accts_for(&["claude"]);
        let m = matrix(&p, &[&p], &accts, cfg.path());
        let get = |n: &str| m.iter().find(|(a, _)| a.name() == n).unwrap().1.clone();
        assert_eq!(get("claude"), Pair::Ready);
        let Pair::Failing(v) = get("codex") else {
            panic!("codex should fail")
        };
        assert!(v.iter().any(|x| x.contains("cannot be run")), "{v:?}");
        assert!(v.iter().any(|x| x.contains("no account")), "{v:?}");
        assert!(v.iter().any(|x| x.contains("allowlist")), "{v:?}");
        // Not in the explicit list: idle, never a gap.
        assert!(matches!(get("agy"), Pair::Idle(_)));
        assert_eq!(m.len(), crate::adapter_registry::ADAPTERS.len());
    }

    #[test]
    fn denied_provider_is_not_a_gap() {
        let t = tempfile::tempdir().unwrap();
        file(t.path(), "claude", "#!/bin/sh\n", 0o755);
        let cfg = tempfile::tempdir().unwrap();
        let p = proj(
            "w",
            &format!(
                "agents_deny = [\"codex\"]\n[agent_env]\nPATH = \"{}\"\n",
                t.path().display()
            ),
        );
        let m = matrix(&p, &[&p], &accts_for(&["claude"]), cfg.path());
        let codex = m.iter().find(|(a, _)| a.name() == "codex").unwrap();
        assert_eq!(codex.1, Pair::Denied);
        assert!(!m
            .iter()
            .any(|(a, x)| a.name() == "codex" && matches!(x, Pair::Failing(_))));
    }
}
