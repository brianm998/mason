// SPDX-License-Identifier: GPL-3.0-or-later

//! Optional OS sandboxing for an agent CLI (Part 6): macOS `sandbox-exec` and
//! Linux `bubblewrap`. Both let the agent write only inside its worktree and
//! MASON's state directory (and scratch space), so a runaway agent cannot change
//! the owner's other files. Reading is open as before, except for the paths in
//! [`SandboxPolicy::deny_read`] (the owner's credentials, MASON's data and
//! configuration, other projects' checkouts: see [`default_deny`]) less the
//! carve-outs in [`SandboxPolicy::allow_read`] (the step's own paths, see
//! [`step_carve_outs`]). The daemon fills both for every agent session whose
//! project has a sandbox on (s3643); its own checks and suites are not wrapped. The network stays on
//! (the agent has to reach its provider) unless the project asks for the
//! allowlist (s1413): then `sandbox-exec` lets the agent reach only MASON's
//! loopback proxy ([`crate::egress`]) and the step contract's socket.
//! Bubblewrap cannot do that yet and refuses. Off by default; turned on per
//! project.
//!
//! The wrappers are pure: they turn a command into the command that runs it
//! under the sandbox. Whether the binary exists is the caller's question
//! ([`available`]), and a missing binary is an error, never a silent fallback to
//! running unsandboxed.

use crate::claude::AgentCommand;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SandboxKind {
    #[default]
    None,
    SandboxExec,
    Bubblewrap,
}

impl SandboxKind {
    pub fn parse(s: &str) -> Result<SandboxKind, String> {
        match s {
            "none" => Ok(SandboxKind::None),
            "sandbox-exec" => Ok(SandboxKind::SandboxExec),
            "bubblewrap" => Ok(SandboxKind::Bubblewrap),
            o => Err(format!(
                "`sandbox` is `none`, `sandbox-exec` or `bubblewrap`, not {o:?}"
            )),
        }
    }

    fn binary(self) -> Option<&'static str> {
        match self {
            SandboxKind::None => None,
            SandboxKind::SandboxExec => Some("sandbox-exec"),
            SandboxKind::Bubblewrap => Some("bwrap"),
        }
    }
}

/// What the sandboxed command may reach over the network.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum NetworkPolicy {
    /// Everything, as without a sandbox.
    #[default]
    Open,
    /// Only the allowlist proxy on this loopback port, and the unix sockets
    /// under `sockets` (the step contract's).
    Proxy { port: u16, sockets: Vec<PathBuf> },
    /// An allowlist was asked for and cannot be enforced: nothing runs.
    Unavailable(String),
}

/// The variables that send a command's HTTP traffic to the proxy.
const PROXY_VARS: [&str; 4] = ["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy"];
/// Emptied, so that nothing goes around the proxy (a direct connection fails).
const NO_PROXY_VARS: [&str; 2] = ["NO_PROXY", "no_proxy"];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SandboxPolicy {
    pub kind: SandboxKind,
    pub worktree: PathBuf,
    pub state_dir: PathBuf,
    /// More places the CLI must write (its own session and config directory in
    /// the home directory). Only paths that exist are bound.
    pub extra: Vec<PathBuf>,
    pub network: NetworkPolicy,
    /// Paths (a tree each) the command may not read. Empty: the machine is readable.
    pub deny_read: Vec<PathBuf>,
    /// Paths inside a denied tree that may be read after all (the step's own).
    pub allow_read: Vec<PathBuf>,
}

/// What a command must never read: the owner's credential stores, MASON's data and
/// configuration directories and every other registered project's checkout.
/// Pure: the caller names the directories.
pub fn default_deny(
    home: &Path,
    data_dir: &Path,
    config_dir: &Path,
    other_checkouts: &[PathBuf],
) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = [
        ".ssh",
        ".config/gh",
        ".aws",
        ".gnupg",
        "Library/Keychains",
        ".netrc",
        ".git-credentials",
    ]
    .iter()
    .map(|r| home.join(r))
    .collect();
    v.push(data_dir.to_path_buf());
    v.push(config_dir.to_path_buf());
    v.extend(other_checkouts.iter().cloned());
    v
}

/// What stays readable inside the denied trees: the step's own worktree, contract
/// socket, session directory and task cache, the project's main `.git`, and the
/// `mason` binary the hook guards run.
pub fn step_carve_outs(
    worktree: &Path,
    socket: &Path,
    session_dir: &Path,
    task_cache: &Path,
    main_git: &Path,
    hook_bin: &Path,
) -> Vec<PathBuf> {
    [
        worktree,
        socket,
        session_dir,
        task_cache,
        main_git,
        hook_bin,
    ]
    .iter()
    .map(|p| p.to_path_buf())
    .collect()
}

/// Is the sandbox's binary on `PATH`?
pub fn available(kind: SandboxKind) -> bool {
    available_in(kind, std::env::var_os("PATH").as_deref())
}

/// Is the sandbox's binary in one of the directories of `path_var` (a `PATH` value)?
pub fn available_in(kind: SandboxKind, path_var: Option<&OsStr>) -> bool {
    let Some(b) = kind.binary() else { return true };
    path_var.is_some_and(|p| std::env::split_paths(p).any(|d| d.join(b).is_file()))
}

/// The refusal for a sandbox whose binary is not in `path_var`, naming the binary.
pub fn require_in(kind: SandboxKind, path_var: Option<&OsStr>) -> Result<(), String> {
    match kind.binary() {
        Some(b) if !available_in(kind, path_var) => Err(format!(
            "the sandbox {kind:?} is configured but its binary `{b}` is not installed (not on \
             PATH); nothing runs without it"
        )),
        _ => Ok(()),
    }
}

/// The real path, where it exists.
pub fn canon(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

impl SandboxPolicy {
    /// Paths are made canonical where they exist: a profile matches real paths
    /// (on macOS `/tmp` is `/private/tmp`).
    pub fn new(kind: SandboxKind, worktree: &Path, state_dir: &Path) -> Self {
        SandboxPolicy {
            kind,
            worktree: canon(worktree),
            state_dir: canon(state_dir),
            extra: vec![],
            network: NetworkPolicy::Open,
            deny_read: vec![],
            allow_read: vec![],
        }
    }
}

fn sbpl(p: &Path) -> Result<String, String> {
    let s = p.to_str().ok_or("a sandbox path is not UTF-8")?;
    if s.chars().any(char::is_control) {
        return Err(format!("a sandbox path has a control character: {s:?}"));
    }
    Ok(format!(
        "(subpath \"{}\")",
        s.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

/// The `sandbox-exec` profile: everything allowed except writing, and writing
/// allowed only under the worktree, the state directory and scratch space. With
/// [`NetworkPolicy::Proxy`] the network is denied but for the proxy and the
/// named unix sockets (so no DNS either), and so is asking another program to
/// open a URL or to act for the agent.
pub fn sandbox_exec_profile(p: &SandboxPolicy) -> Result<String, String> {
    let mut s =
        String::from("(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write*\n");
    for path in [&p.worktree, &p.state_dir].into_iter().chain(&p.extra) {
        s.push_str(&format!("  {}\n", sbpl(path)?));
    }
    for scratch in ["/private/tmp", "/private/var/folders", "/dev"] {
        s.push_str(&format!("  {}\n", sbpl(Path::new(scratch))?));
    }
    s.push_str(")\n");
    // Later rules win: every denial first, then the carve-outs inside them.
    for path in &p.deny_read {
        s.push_str(&format!("(deny file-read* {})\n", sbpl(path)?));
    }
    for path in &p.allow_read {
        s.push_str(&format!("(allow file-read* {})\n", sbpl(path)?));
    }
    // A tool resolving a carve-out stats each directory above it (`realpath`, `getcwd`),
    // also the denied ones: their metadata only, so their names and contents stay closed.
    let above: std::collections::BTreeSet<&Path> = p
        .allow_read
        .iter()
        .flat_map(|a| a.ancestors().skip(1))
        .filter(|a| p.deny_read.iter().any(|d| a.starts_with(d)))
        .collect();
    for path in above {
        let literal = sbpl(path)?.replacen("subpath", "literal", 1);
        s.push_str(&format!("(allow file-read-metadata {literal})\n"));
    }
    match &p.network {
        NetworkPolicy::Open => {}
        NetworkPolicy::Proxy { port, sockets } => {
            s.push_str("(deny network*)\n");
            s.push_str(&format!(
                "(allow network-outbound (remote ip \"localhost:{port}\"))\n"
            ));
            for path in sockets {
                s.push_str(&format!(
                    "(allow network-outbound (remote unix-socket {}))\n",
                    sbpl(path)?
                ));
            }
            s.push_str("(deny lsopen)\n(deny appleevent-send)\n");
        }
        NetworkPolicy::Unavailable(why) => return Err(why.clone()),
    }
    Ok(s)
}

/// The `bwrap` arguments that precede the program: the machine read-only, the
/// worktree and state directory writable, a private `/tmp`, `/proc` and `/dev`,
/// the network shared, and the sandbox dying with its parent.
pub fn bwrap_args(p: &SandboxPolicy) -> Vec<String> {
    let wt = p.worktree.display().to_string();
    let st = p.state_dir.display().to_string();
    let mut a: Vec<String> = [
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/tmp",
    ]
    .map(String::from)
    .to_vec();
    // A denied directory is hidden under an empty tmpfs, a denied file under /dev/null; the
    // carve-outs are then bound back, before the writable binds.
    for d in p.deny_read.iter().filter(|d| d.exists()) {
        if d.is_dir() {
            a.extend(["--tmpfs".into(), d.display().to_string()]);
        } else {
            a.extend([
                "--ro-bind".into(),
                "/dev/null".into(),
                d.display().to_string(),
            ]);
        }
    }
    for d in p.allow_read.iter().filter(|d| d.exists()) {
        a.extend([
            "--ro-bind".into(),
            d.display().to_string(),
            d.display().to_string(),
        ]);
    }
    let extra: Vec<String> = p
        .extra
        .iter()
        .filter(|e| e.exists())
        .map(|e| e.display().to_string())
        .collect();
    for d in [&wt, &st].into_iter().chain(&extra) {
        a.extend(["--bind".into(), d.clone(), d.clone()]);
    }
    a.extend(["--unshare-pid".into(), "--die-with-parent".into()]);
    a.extend(["--chdir".into(), wt]);
    a.push("--".into());
    a
}

/// The sandbox's own argv, to be followed by the program; `None` for [`SandboxKind::None`].
/// An allowlist the sandbox cannot enforce is an error.
fn prefix(p: &SandboxPolicy) -> Result<Option<Vec<String>>, String> {
    match &p.network {
        NetworkPolicy::Open => {}
        NetworkPolicy::Unavailable(why) => return Err(why.clone()),
        NetworkPolicy::Proxy { .. } => {
            if p.kind != SandboxKind::SandboxExec {
                return Err(format!(
                    "`network = \"allowlist\"` is enforced only by sandbox-exec, not by {:?}",
                    p.kind
                ));
            }
        }
    }
    Ok(match p.kind {
        SandboxKind::None => None,
        SandboxKind::SandboxExec => Some(vec![
            "sandbox-exec".to_string(),
            "-p".to_string(),
            sandbox_exec_profile(p)?,
        ]),
        SandboxKind::Bubblewrap => {
            let mut v = vec!["bwrap".to_string()];
            v.extend(bwrap_args(p));
            Some(v)
        }
    })
}

/// `argv` run under the sandbox (the daemon's own commands: checks, suites, scripts).
/// `SandboxKind::None` returns it unchanged.
pub fn wrap_argv(argv: Vec<String>, p: &SandboxPolicy) -> Result<Vec<String>, String> {
    let Some(mut v) = prefix(p)? else {
        return Ok(argv);
    };
    v.extend(argv);
    Ok(v)
}

/// `cmd` run under the sandbox. `SandboxKind::None` returns it unchanged. Under
/// an allowlist its environment points at the proxy; a sandbox that cannot
/// enforce the allowlist is an error.
pub fn wrap(mut cmd: AgentCommand, p: &SandboxPolicy) -> Result<AgentCommand, String> {
    if let NetworkPolicy::Proxy { port, .. } = &p.network {
        if p.kind == SandboxKind::SandboxExec {
            cmd.env.retain(|(k, _)| {
                !PROXY_VARS.contains(&k.as_str()) && !NO_PROXY_VARS.contains(&k.as_str())
            });
            let url = format!("http://127.0.0.1:{port}");
            cmd.env
                .extend(PROXY_VARS.map(|k| (k.to_string(), url.clone())));
            cmd.env
                .extend(NO_PROXY_VARS.map(|k| (k.to_string(), String::new())));
        }
    }
    let mut argv = vec![cmd.program.display().to_string()];
    argv.extend(cmd.args.iter().cloned());
    let w = wrap_argv(argv, p)?;
    if p.kind == SandboxKind::None {
        return Ok(cmd);
    }
    let mut it = w.into_iter();
    let program = PathBuf::from(it.next().unwrap_or_default());
    Ok(AgentCommand {
        program,
        args: it.collect(),
        ..cmd
    })
}

/// [`wrap`] when a policy is set, refusing (not skipping) when its binary is missing.
pub fn apply(
    cmd: AgentCommand,
    policy: Option<&SandboxPolicy>,
) -> Result<AgentCommand, mason_adapter_api::AdapterError> {
    let Some(p) = policy else { return Ok(cmd) };
    require_in(p.kind, std::env::var_os("PATH").as_deref())
        .map_err(mason_adapter_api::AdapterError::Other)?;
    wrap(cmd, p).map_err(mason_adapter_api::AdapterError::Other)
}
