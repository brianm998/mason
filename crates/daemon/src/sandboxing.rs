// SPDX-License-Identifier: GPL-3.0-or-later

//! The OS sandbox of an agent session (s3643): where it may write, what it may not read and
//! what of that it may read after all. The wrappers themselves are in
//! `mason_adapters::sandbox`; this names the directories.

use crate::config::{DaemonConfig, ProjectCfg};
use mason_adapters::sandbox::{
    canon, default_deny, step_carve_outs, SandboxKind, SandboxPolicy,
};
use std::path::{Path, PathBuf};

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
    let kind = project.agent().sandbox;
    if kind == SandboxKind::None {
        return None;
    }
    let state = cfg.agent_state_dir();
    let mut p = SandboxPolicy::new(kind, wt, &state);
    let main_git = project.path.join(".git");
    let cache = step.task.map(|t| cfg.task_cache_dir(t));
    if let Some(home) = &step.home {
        p.extra = [".claude", ".claude.json", ".codex"]
            .iter()
            .map(|f| home.join(f))
            .collect();
    }
    // A worktree's commits are written into the main repository's `.git`.
    p.extra.push(main_git.clone());
    p.extra.extend(cache.clone());

    // Without a home directory there are no credential stores to name under it; MASON's own
    // directories and the other checkouts are denied all the same.
    let home = step.home.clone().unwrap_or_else(|| PathBuf::from("/nonexistent"));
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
        &state,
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
