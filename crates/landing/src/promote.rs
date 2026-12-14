// SPDX-License-Identifier: GPL-3.0-or-later

//! Moving the base branch to a commit, only ever by fast-forward. Used by the
//! single-task `direct` lander and by the batch engine alike.

use crate::git::{self, GitError};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug)]
pub enum PromoteError {
    /// The base moved since we looked: someone else landed first.
    Moved,
    Git(GitError),
    /// No remote, and the base branch is checked out somewhere: updating it
    /// would change files under someone.
    LocalBaseCheckedOut(PathBuf),
}

impl From<GitError> for PromoteError {
    fn from(e: GitError) -> Self {
        PromoteError::Git(e)
    }
}

/// Whether an error is the credential (or the account's rights) being refused, or the branch
/// being protected: waiting does not change it. The one copy of the rule; the daemon's
/// `net::refused` calls it.
pub fn refused(e: &str) -> bool {
    let l = e.to_ascii_lowercase();
    [
        "authentication failed",
        "permission denied",
        "could not read username",
        "invalid username or password",
        "bad credentials",
        "error: 401",
        "error: 403",
        "protected branch",
    ]
    .iter()
    .any(|m| l.contains(m))
}

/// Whether a failed push is the remote rejecting it for a reason of its own that a later try may
/// not meet ("remote rejected", #1247) and not a refusal.
pub fn transient_rejection(e: &str) -> bool {
    !refused(e) && e.to_ascii_lowercase().contains("remote rejected")
}

/// Make `base` point at `commit`.
///
/// With a remote: a plain push, refused by the remote unless it is a
/// fast-forward. Without: a compare-and-swap `update-ref` against the tip
/// last seen at `base_ref`. `wt` is any worktree of the repository (the push
/// runs there).
///
/// A push the remote rejects transiently while the base has not moved is tried again after each
/// wait of `push_backoff` (empty: once). Each new try follows a fetch: a moved base is `Moved`,
/// a base that already holds `commit` is success.
pub fn promote(
    repo: &Path,
    wt: &Path,
    remote: Option<&str>,
    base: &str,
    base_ref: &str,
    commit: &str,
    push_backoff: &[Duration],
) -> Result<(), PromoteError> {
    if let Some(r) = remote {
        let dest = format!("{commit}:refs/heads/{base}");
        let before = git::rev_parse(wt, base_ref).ok();
        let mut waits = push_backoff.iter();
        loop {
            let e = match git::run(wt, &["push", "--porcelain", "--", r, &dest]) {
                Ok(_) => return Ok(()),
                Err(e) => e,
            };
            // Don't read git's words for a race: ask whether the remote's base moved
            // since we looked. If it did, someone else landed first.
            let _ = git::run(wt, &["fetch", "--prune", r]);
            let after = git::rev_parse(wt, base_ref).ok();
            if before.is_some() && after != before {
                return Err(PromoteError::Moved);
            }
            if !transient_rejection(&e.stderr) {
                return Err(PromoteError::Git(e));
            }
            if git::is_ancestor(wt, commit, base_ref) {
                return Ok(());
            }
            let Some(wait) = waits.next() else {
                return Err(PromoteError::Git(e));
            };
            std::thread::sleep(*wait);
        }
    }
    let old = git::rev_parse(repo, base_ref)?;
    if old == commit {
        return Ok(());
    }
    if let Some((p, _)) = git::worktrees(repo)?
        .into_iter()
        .find(|(_, b)| b.as_deref() == Some(base))
    {
        return Err(PromoteError::LocalBaseCheckedOut(p));
    }
    match git::run(
        repo,
        &["update-ref", &format!("refs/heads/{base}"), commit, &old],
    ) {
        Ok(_) => Ok(()),
        Err(_) => Err(PromoteError::Moved),
    }
}

/// What `sync_local_base` found and did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncOutcome {
    /// The local base already equals the remote's.
    Current,
    /// The local base was fast-forwarded to the remote's.
    Moved { from: String, to: String },
    /// The local base has commits the remote lacks (ahead, or diverged); left alone.
    Diverged { ahead: u32, behind: u32 },
    /// Checked out at `path`, and git refused the fast-forward (uncommitted changes to files the
    /// remote changed); nothing was touched.
    Refused { path: PathBuf, why: String },
    /// Not looked at: no local base branch, or the remote's base could not be read.
    Skipped(String),
}

impl SyncOutcome {
    /// Whether the local base now equals the remote's.
    pub fn in_sync(&self) -> bool {
        matches!(self, SyncOutcome::Current | SyncOutcome::Moved { .. })
    }

    /// Why the local base is not the remote's, in words for the owner; `None` when it is.
    pub fn problem(&self) -> Option<String> {
        match self {
            SyncOutcome::Current | SyncOutcome::Moved { .. } => None,
            SyncOutcome::Diverged { ahead, behind } => Some(if *behind == 0 {
                format!("the local base has {ahead} commits the remote lacks")
            } else {
                format!(
                    "the local base has {ahead} commits the remote lacks and the remote has {behind} the local base lacks"
                )
            }),
            SyncOutcome::Refused { path, .. } => Some(format!(
                "the checkout at {} has uncommitted changes to files the remote changed",
                path.display()
            )),
            SyncOutcome::Skipped(why) => Some(why.clone()),
        }
    }
}

/// Bring `refs/heads/<base>` of `repo` up to the remote's base, by fast-forward only. It fetches
/// the remote first (best effort), then: a local base behind the remote is moved (compare-and-swap
/// `update-ref` when no worktree has it checked out, `merge --ff-only` in the worktree that has
/// it); equal is nothing; a local base with commits the remote lacks is left alone. It never
/// resets, stashes, checks out or cleans, and touches no branch but `<base>`. Never an error:
/// every refusal is an outcome.
pub fn sync_local_base(repo: &Path, remote: &str, base: &str) -> SyncOutcome {
    let _ = git::run(repo, &["fetch", "--quiet", remote, base]);
    let remote_ref = format!("refs/remotes/{remote}/{base}");
    let local_ref = format!("refs/heads/{base}");
    let Ok(target) = git::rev_parse(repo, &remote_ref) else {
        return SyncOutcome::Skipped(format!(
            "the remote base {remote}/{base} cannot be read, so it cannot be compared with the local one"
        ));
    };
    let Ok(old) = git::rev_parse(repo, &local_ref) else {
        return SyncOutcome::Skipped(format!("there is no local branch {base}"));
    };
    if old == target {
        return SyncOutcome::Current;
    }
    if !git::is_ancestor(repo, &old, &target) {
        let ahead = git::commits_ahead(repo, &target, &old).unwrap_or(0);
        let behind = git::commits_ahead(repo, &old, &target).unwrap_or(0);
        return SyncOutcome::Diverged { ahead, behind };
    }
    let checked_out = git::worktrees(repo).ok().and_then(|w| {
        w.into_iter()
            .find(|(_, b)| b.as_deref() == Some(base))
            .map(|(p, _)| p)
    });
    let moved = SyncOutcome::Moved {
        from: old.clone(),
        to: target.clone(),
    };
    match checked_out {
        Some(path) => match git::run(&path, &["merge", "--ff-only", "--quiet", &target]) {
            Ok(_) => moved,
            Err(e) => SyncOutcome::Refused {
                path,
                why: e.stderr.trim().to_string(),
            },
        },
        None => match git::run(repo, &["update-ref", &local_ref, &target, &old]) {
            Ok(_) => moved,
            // The ref moved under us: look again next time.
            Err(e) => SyncOutcome::Skipped(format!(
                "the local base moved while it was being updated: {}",
                e.stderr.trim()
            )),
        },
    }
}

/// `sync_local_base` after a landing, best effort: the outcome never fails the landing. A change
/// of state for a repository and base (not each landing) is written to stderr, once.
pub fn sync_after_promote(repo: &Path, remote: Option<&str>, base: &str) -> Option<SyncOutcome> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<HashMap<(PathBuf, String), String>>> = OnceLock::new();
    let remote = remote?;
    let out = sync_local_base(repo, remote, base);
    let state = match &out {
        SyncOutcome::Current | SyncOutcome::Moved { .. } => "in sync".to_string(),
        o => o.problem().unwrap_or_default(),
    };
    let mut seen = SEEN
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev = seen.insert((repo.to_path_buf(), base.to_string()), state.clone());
    if prev.as_deref() != Some(state.as_str()) && state != "in sync" {
        eprintln!(
            "landing: the local {base} of {} is not the remote's: {state}; `git -C {} merge --ff-only {remote}/{base}` fixes a clean checkout",
            repo.display(),
            repo.display()
        );
    }
    Some(out)
}
