// SPDX-License-Identifier: GPL-3.0-or-later

//! Resolving a difficult task's conflict with the base while it waits (#3052). The base is
//! merged into a throwaway worktree on the task's pinned head, with the known resolvers and then
//! the light-tier session (gated and audited as at assembly). The resolved merge commit is kept
//! under [`crate::batch::ahead_ref`], so assembling the task's batch merges it cleanly. The task's
//! own branch and pinned head are not moved: the head that was tested and judged stays the head.

use crate::agent::ConflictAgent;
use crate::batch::ahead_ref;
use crate::git::{self, CatchUp, GitError};
use crate::resolve::Resolvers;
use std::path::Path;

/// How the attempt ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ahead {
    /// The merge commit, now kept under the task's ahead ref.
    Resolved(String),
    /// The head already holds the base, or the base merges without a conflict: nothing to keep.
    Current,
    /// The resolution was refused (or the session failed): the conflicted files, newline-separated.
    Refused(String),
}

/// Merge `base_ref` into `head` in the throwaway worktree `dir` (created and removed here).
#[allow(clippy::too_many_arguments)]
pub fn resolve(
    repo: &Path,
    dir: &Path,
    task: u64,
    head: &str,
    base_ref: &str,
    json_union: &[String],
    known: &Resolvers,
    agent: &dyn ConflictAgent,
) -> Result<Ahead, GitError> {
    git::remove_worktree(repo, dir);
    if let Some(parent) = dir.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    git::run(
        repo,
        &[
            "worktree",
            "add",
            "--detach",
            &dir.display().to_string(),
            head,
        ],
    )?;
    let done = (|| {
        match git::catch_up_agent(dir, base_ref, json_union, known, agent, task)? {
            CatchUp::UpToDate => Ok(Ahead::Current),
            CatchUp::Conflict(files) => Ok(Ahead::Refused(files)),
            CatchUp::Merged => {
                let merged = git::rev_parse(dir, "HEAD")?;
                // Only a merge commit on the task's head is kept (not a fast-forward to the base).
                let parent = git::rev_parse(dir, "HEAD^1").unwrap_or_default();
                if parent != head {
                    return Ok(Ahead::Current);
                }
                git::run(repo, &["update-ref", &ahead_ref(task, head), &merged])?;
                Ok(Ahead::Resolved(merged))
            }
        }
    })();
    git::remove_worktree(repo, dir);
    done
}

/// The refs under `refs/mason/ahead/` that belong to no `(task, head)` of `live`.
pub fn stale_refs(repo: &Path, live: &[(u64, String)]) -> Vec<String> {
    let out = git::run(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname)",
            crate::batch::AHEAD_PREFIX,
        ],
    )
    .unwrap_or_default();
    out.lines()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .filter(|r| !live.iter().any(|(t, h)| *r == ahead_ref(*t, h)))
        .map(String::from)
        .collect()
}

/// Is the resolved merge of `task`'s pinned `head` kept?
pub fn exists(repo: &Path, task: u64, head: &str) -> bool {
    git::rev_parse(repo, &ahead_ref(task, head)).is_ok()
}
