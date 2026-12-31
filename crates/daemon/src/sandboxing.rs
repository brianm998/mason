// SPDX-License-Identifier: GPL-3.0-or-later

//! The OS sandbox of an agent session (s3643) and of the commands the daemon runs on this
//! machine for a check, suite or script (s3934): where it may write, what it may not read and
//! what of that it may read after all. The wrappers themselves are in
//! `mason_adapters::sandbox`; this names the directories.

use crate::config::{DaemonConfig, ProjectCfg};
use crate::daemon::Daemon;
use mason_adapters::egress::Proxy;
use mason_adapters::sandbox::{
    canon, default_deny, step_carve_outs, NetworkPolicy, SandboxKind, SandboxPolicy,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What the policy depends on besides the project and its worktree.
#[derive(Clone, Debug, Default)]
pub struct Step {
    /// The task, for a step of the graph: its folder and cache directory are its own.
    pub task: Option<u64>,
    pub home: Option<PathBuf>,
    /// The checkouts of every registered project, the step's own included.
    pub other_checkouts: Vec<PathBuf>,
    /// An agent CLI the project borrows from MASON's data directory.
    pub agent_bin: Option<PathBuf>,
}

/// The policy of an agent session in `wt`; `None` when the project has no sandbox.
pub fn agent_policy(
    cfg: &DaemonConfig,
    project: &ProjectCfg,
    wt: &Path,
    step: &Step,
) -> Option<SandboxPolicy> {
    let mut p = base_policy(cfg, project, wt, &cfg.agent_state_dir(), step)?;
    if let Some(home) = &step.home {
        p.extra.extend(
            [".claude", ".claude.json", ".codex"]
                .iter()
                .map(|f| home.join(f)),
        );
    }
    Some(p)
}

/// What an agent session and a command share: the read boundary and the writes into the
/// worktree, `state`, the main `.git` and the task's cache.
fn base_policy(
    cfg: &DaemonConfig,
    project: &ProjectCfg,
    wt: &Path,
    state: &Path,
    step: &Step,
) -> Option<SandboxPolicy> {
    let kind = project.agent().sandbox;
    if kind == SandboxKind::None {
        return None;
    }
    let mut p = SandboxPolicy::new(kind, wt, state);
    let main_git = project.path.join(".git");
    let cache = step.task.map(|t| cfg.task_cache_dir(t));
    // A worktree's commits are written into the main repository's `.git`.
    p.extra.push(main_git.clone());
    p.extra.extend(cache.clone());

    // Without a home directory there are no credential stores to name under it; MASON's own
    // directories and the other checkouts are denied all the same.
    let home = step
        .home
        .clone()
        .unwrap_or_else(|| PathBuf::from("/nonexistent"));
    let own = canon(&project.path);
    let others: Vec<PathBuf> = step
        .other_checkouts
        .iter()
        .filter(|o| {
            // Two projects may share one repository; a checkout around this one is not another's.
            let o = canon(o);
            !own.starts_with(&o) && !o.starts_with(&own)
        })
        .cloned()
        .collect();
    let deny = default_deny(&home, &cfg.data_dir, &cfg.config_dir, &others);

    let mcp = &cfg.mcp_bin;
    let hook = mcp.with_file_name(format!("mason{}", std::env::consts::EXE_SUFFIX));
    let mut allow = step_carve_outs(
        wt,
        &cfg.sockets_dir(),
        state,
        cache.as_deref().unwrap_or(wt),
        &main_git,
        &hook,
    );
    allow.push(mcp.clone());
    allow.extend(step.task.map(|t| cfg.task_dir(t)));
    allow.extend(step.agent_bin.clone());

    p.deny_read = both(deny);
    p.allow_read = both(allow);
    Some(p)
}

/// The registered project a command in `cwd` belongs to. MASON's own worktree directories
/// decide first: a command's code can rewrite the worktree's `.git` to point elsewhere, but
/// cannot move the worktree. Elsewhere, the repository `cwd` is a checkout of.
pub fn project_at(d: &Daemon, cwd: &Path) -> Option<ProjectCfg> {
    let cwd = canon(cwd);
    let under = |root: PathBuf| -> Option<String> {
        let rest = cwd.strip_prefix(canon(&root)).ok()?;
        rest.components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
    };
    let projects = d.projects();
    // `w/<project>/<task>`, `w/schedules/<project>-<name>`, `l/<project>[-<what>]`.
    let named = match under(d.cfg.worktrees_dir()) {
        Some(n) if n == "schedules" => under(d.cfg.worktrees_dir().join("schedules")),
        Some(n) => Some(n),
        None => under(d.cfg.landing_dir()),
    };
    let by_path = named.and_then(|n| {
        projects
            .values()
            .filter(|p| n == p.id || n.starts_with(&format!("{}-", p.id)))
            .max_by_key(|p| p.id.len())
    });
    if let Some(p) = by_path {
        return Some((*p).clone());
    }
    let name = crate::remote::project_of(d, &cwd)?;
    projects
        .values()
        .find(|p| p.id == name)
        .map(|p| (*p).clone())
}

/// The allowlist proxy of one command, when its sandboxed project asks for one; kept alive
/// while the command runs. The port is remembered under `log_dir`, so that a daemon which
/// restarts and collects the command opens the port its profile names.
pub struct Egress {
    proxy: Option<Arc<Proxy>>,
    network: NetworkPolicy,
}

pub fn command_egress(
    d: &Daemon,
    project: &ProjectCfg,
    task: Option<u64>,
    id: &str,
    log_dir: &Path,
) -> Egress {
    let agent = project.agent();
    let mut p = SandboxPolicy::default();
    let proxy = agent
        .network_allow
        .filter(|_| agent.sandbox != SandboxKind::None)
        .and_then(|hosts| {
            let dir = task.map_or_else(|| d.cfg.data_dir.clone(), |t| d.cfg.task_dir(t));
            crate::jobs::open_command_egress(
                hosts,
                &dir,
                log_dir.join(format!("{id}.egress.port")),
                d.cfg.sockets_dir(),
                &mut p,
            )
        });
    Egress {
        proxy,
        network: p.network,
    }
}

impl Egress {
    /// The port the command reaches its allowlist through, for tests and messages.
    pub fn port(&self) -> Option<u16> {
        self.proxy.as_ref().map(|p| p.port())
    }
}

/// The policy of a command the daemon runs in `wt` with the environment `env`; `None` when the
/// project has no sandbox. The agent's boundary without its home-directory writes, plus the
/// build caches and the files the daemon names to the command.
pub fn command_policy(
    d: &Daemon,
    project: &ProjectCfg,
    wt: &Path,
    env: &[(String, String)],
    egress: &Egress,
) -> Option<SandboxPolicy> {
    let var = |name: &str| {
        env.iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
    };
    let path = |name: &str| var(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let task = var("MASON_TASK").and_then(|t| t.parse().ok()).or_else(|| {
        // A check without the variable still names its task's cache.
        path("MASON_TASK_CACHE")?
            .file_name()?
            .to_str()?
            .parse()
            .ok()
    });
    let home = path("HOME");
    let step = Step {
        task,
        home: home.clone(),
        other_checkouts: d.projects().values().map(|p| p.path.clone()).collect(),
        agent_bin: None,
    };
    let mut p = base_policy(&d.cfg, project, wt, wt, &step)?;
    p.network = egress.network.clone();

    let cargo = path("CARGO_HOME").or_else(|| home.as_ref().map(|h| h.join(".cargo")));
    let mut write = vec![];
    if let Some(c) = &cargo {
        // Not the whole of it: `bin` and `config.toml` run outside the sandbox later.
        write.extend(
            [
                "registry",
                "git",
                ".package-cache",
                ".package-cache-mutate",
                ".global-cache",
                ".global-cache-journal",
            ]
            .map(|f| c.join(f)),
        );
        // A publishing token is a credential store like the others.
        let secrets = ["credentials", "credentials.toml"].map(|f| c.join(f));
        p.deny_read.extend(both(secrets.to_vec()));
    }
    if let Some(h) = &home {
        write.extend(
            [
                "Library/Developer/Xcode/DerivedData",
                "Library/Caches/org.swift.swiftpm",
            ]
            .map(|f| h.join(f)),
        );
        if let (Some(t), Some(template)) = (task, &project.task_cache) {
            write.push(PathBuf::from(crate::taskcache::expand(template, t, h)));
        }
    }
    write.extend(path("CARGO_TARGET_DIR"));
    write.extend(path("MASON_TASK_CACHE"));
    write.extend(path(crate::xcodecache::STORE_ENV));
    let files: Vec<PathBuf> = ["MASON_RESULT_FILE", "MASON_PROGRESS_FILE"]
        .iter()
        .filter_map(|n| path(n))
        .collect();
    // bubblewrap binds only what exists, and these are made by the command: its task folder.
    if p.kind == SandboxKind::Bubblewrap {
        write.extend(
            files
                .iter()
                .filter_map(|f| f.parent().map(Path::to_path_buf)),
        );
    } else {
        write.extend(files.iter().cloned());
    }
    let mut read = write.clone();
    read.extend(path(crate::gates::ENV));
    read.extend(path(crate::exitcov::SELECTION_ENV));
    read.extend(path(crate::xcodecache::CONFIG_ENV));
    // The files a command creates do not exist yet: name them under their real parents.
    let real = |f: PathBuf| match (f.parent(), f.file_name()) {
        (Some(dir), Some(name)) if !f.exists() => canon(dir).join(name),
        _ => canon(&f),
    };
    for f in write {
        let q = real(f);
        if !p.extra.contains(&q) {
            p.extra.push(q);
        }
    }
    p.allow_read.extend(both(read));
    Some(p)
}

/// The argv of a command `id` of the daemon's in `cwd`, under its project's sandbox. A
/// project without one gets `argv` back unchanged; a sandbox that cannot be applied is an
/// error and nothing runs.
pub fn confine(
    d: &Daemon,
    project: Option<&ProjectCfg>,
    cwd: &Path,
    argv: Vec<String>,
    env: &mut Vec<(String, String)>,
    egress: Option<&Egress>,
) -> Result<Vec<String>, String> {
    let policy = match (project, egress) {
        (Some(p), Some(e)) => command_policy(d, p, cwd, env, e),
        _ => None,
    };
    crate::runenv::sandboxed_argv(argv, env, policy.as_ref())
}

/// [`confine`] for a command that may also read `read` and write `write`, folders the project
/// lists (`[agent_scripts]`, task 4900). A project without a sandbox gets `argv` back unchanged.
#[allow(clippy::too_many_arguments)]
pub fn confine_folders(
    d: &Daemon,
    project: &ProjectCfg,
    cwd: &Path,
    argv: Vec<String>,
    env: &mut Vec<(String, String)>,
    egress: &Egress,
    read: &[PathBuf],
    write: &[PathBuf],
) -> Result<Vec<String>, String> {
    let policy = command_policy(d, project, cwd, env, egress).map(|mut p| {
        for q in both(write.to_vec()) {
            p.allow_read.push(q.clone());
            p.extra.push(q);
        }
        p.allow_read.extend(both(read.to_vec()));
        p
    });
    crate::runenv::sandboxed_argv(argv, env, policy.as_ref())
}

/// Each path as named and, where that differs, as it really is: a profile matches real paths,
/// and a symlink on the way has to be readable to be followed.
fn both(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = vec![];
    for p in paths {
        for q in [canon(&p), p] {
            if !out.contains(&q) {
                out.push(q);
            }
        }
    }
    out
}
