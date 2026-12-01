// SPDX-License-Identifier: GPL-3.0-or-later

//! Optional OS sandboxing for an agent CLI (Part 6): macOS `sandbox-exec` and
//! Linux `bubblewrap`. Both let the agent read the machine as before but write
//! only inside its worktree and MASON's state directory (and scratch space), so a
//! runaway agent cannot change the owner's other files. The network stays on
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxPolicy {
    pub kind: SandboxKind,
    pub worktree: PathBuf,
    pub state_dir: PathBuf,
    /// More places the CLI must write (its own session and config directory in
    /// the home directory). Only paths that exist are bound.
    pub extra: Vec<PathBuf>,
    pub network: NetworkPolicy,
}

/// Is the sandbox's binary on `PATH`?
pub fn available(kind: SandboxKind) -> bool {
    let Some(b) = kind.binary() else { return true };
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(b).is_file()))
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

/// `cmd` run under the sandbox. `SandboxKind::None` returns it unchanged. Under
/// an allowlist its environment points at the proxy; a sandbox that cannot
/// enforce the allowlist is an error.
pub fn wrap(mut cmd: AgentCommand, p: &SandboxPolicy) -> Result<AgentCommand, String> {
    match &p.network {
        NetworkPolicy::Open => {}
        NetworkPolicy::Unavailable(why) => return Err(why.clone()),
        NetworkPolicy::Proxy { port, .. } => {
            if p.kind != SandboxKind::SandboxExec {
                return Err(format!(
                    "`network = \"allowlist\"` is enforced only by sandbox-exec, not by {:?}",
                    p.kind
                ));
            }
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
    let program = cmd.program.display().to_string();
    let (wrapper, mut args) = match p.kind {
        SandboxKind::None => return Ok(cmd),
        SandboxKind::SandboxExec => (
            "sandbox-exec",
            vec!["-p".to_string(), sandbox_exec_profile(p)?],
        ),
        SandboxKind::Bubblewrap => ("bwrap", bwrap_args(p)),
    };
    args.push(program);
    args.extend(cmd.args.iter().cloned());
    Ok(AgentCommand {
        program: PathBuf::from(wrapper),
        args,
        ..cmd
    })
}

/// [`wrap`] when a policy is set, refusing (not skipping) when its binary is missing.
pub fn apply(
    cmd: AgentCommand,
    policy: Option<&SandboxPolicy>,
) -> Result<AgentCommand, mason_adapter_api::AdapterError> {
    let Some(p) = policy else { return Ok(cmd) };
    if !available(p.kind) {
        return Err(mason_adapter_api::AdapterError::Other(format!(
            "the sandbox {:?} is configured but its binary is not installed",
            p.kind
        )));
    }
    wrap(cmd, p).map_err(mason_adapter_api::AdapterError::Other)
}
