// SPDX-License-Identifier: GPL-3.0-or-later

//! Resolving a difficult task's conflict with the base while it waits (#3052). The base is
//! merged into a throwaway worktree on the task's pinned head, with the known resolvers and then
//! the light-tier session (gated and audited as at assembly). The resolved merge commit is kept
//! under [`crate::batch::ahead_ref`], so assembling the task's batch merges it cleanly. The task's
//! own branch and pinned head are not moved: the head that was tested and judged stays the head.
//!
//! A merge a session resolved in a `.rs` file is built before it is kept (decision 4139). A red
//! build goes to one more session with the compiler's errors, and a second red refuses the
//! resolution. A check that could not run decides nothing.

use crate::agent::{ConflictAgent, End, Outcome, Request};
use crate::batch::ahead_ref;
use crate::git::{self, CatchUp, GitError};
use crate::resolve::Resolvers;
use std::path::Path;
use std::sync::Mutex;

/// What the build check said about a merged tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checked {
    Passed,
    /// The tree does not build: the compiler's first errors.
    Failed(String),
    /// The check could not run (no slot in time, killed): why. It decides nothing.
    Unchecked(String),
}

/// Most of the compiler's output kept for the second session and the send-back.
const ERRORS_LIMIT: usize = 4_000;

impl Checked {
    /// The verdict of a check command that ran to its end. A failure counts only when the output
    /// holds a compiler diagnostic and nothing says the compiler was killed or the disk was full.
    pub fn of(passed: bool, output: &str) -> Checked {
        if passed {
            return Checked::Passed;
        }
        let lines: Vec<&str> = output.lines().collect();
        let first = lines.iter().position(|l| l.starts_with("error"));
        let diagnosed = lines
            .iter()
            .any(|l| l.starts_with("error[") || l.trim_start().starts_with("--> "));
        let outside = output.contains("(signal:") || output.contains("No space left on device");
        match first {
            Some(at) if diagnosed && !outside => {
                let mut text = lines[at..].join("\n");
                if text.len() > ERRORS_LIMIT {
                    let mut end = ERRORS_LIMIT;
                    while !text.is_char_boundary(end) {
                        end -= 1;
                    }
                    text.truncate(end);
                    text.push_str("\n… (cut)");
                }
                Checked::Failed(text)
            }
            _ => {
                let tail = &lines[lines.len().saturating_sub(5)..];
                Checked::Unchecked(format!(
                    "the check failed without a compiler error: {}",
                    tail.join(" / ")
                ))
            }
        }
    }
}

/// Builds the merged tree in the worktree it is given.
pub type BuildCheck<'a> = dyn Fn(&Path) -> Checked + 'a;

/// How the attempt ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ahead {
    /// The merge commit, now kept under the task's ahead ref.
    Resolved(String),
    /// Kept as [`Ahead::Resolved`] is, but the build check could not run.
    Unchecked { commit: String, why: String },
    /// The head already holds the base, or the base merges without a conflict: nothing to keep.
    Current,
    /// The resolution was refused (or the session failed): the conflicted files, newline-separated.
    Refused(String),
    /// Neither the resolution nor the second session's repair builds: nothing is kept.
    Broken { files: String, errors: String },
}

/// Notes the files a session was asked to resolve: empty when no session was needed.
#[derive(Debug)]
struct Watch<'a> {
    inner: &'a dyn ConflictAgent,
    files: Mutex<Vec<String>>,
}

impl ConflictAgent for Watch<'_> {
    fn resolve(&self, req: &Request<'_>) -> End {
        *self.files.lock().unwrap_or_else(|e| e.into_inner()) = req.files.clone();
        self.inner.resolve(req)
    }
    fn record(&self, task: u64, files: &[String], outcome: Outcome) {
        self.inner.record(task, files, outcome);
    }
}

/// The second session: the same request, led by why the first resolution does not build.
#[derive(Debug)]
struct WithErrors<'a> {
    inner: &'a dyn ConflictAgent,
    errors: &'a str,
}

impl ConflictAgent for WithErrors<'_> {
    fn resolve(&self, req: &Request<'_>) -> End {
        let mut req = req.clone();
        req.context = format!(
            "## The merge was resolved, but it does not build\n\
             The files below hold that resolution. Fix it so that the tree builds. The \
             compiler said:\n```\n{}\n```\n\n{}",
            self.errors, req.context
        );
        self.inner.resolve(&req)
    }
    fn record(&self, task: u64, files: &[String], outcome: Outcome) {
        self.inner.record(task, files, outcome);
    }
}

/// Make the merge of `merged` again as a merge in progress holding its tree, and let one more
/// session repair it under the same gate. `None` when the gate refuses what it left.
fn repair(
    dir: &Path,
    task: u64,
    head: &str,
    merged: &str,
    session_files: &[String],
    errors: &str,
    agent: &dyn ConflictAgent,
) -> Result<Option<String>, GitError> {
    let tip = git::rev_parse(dir, &format!("{merged}^2"))?;
    // Without the list only the session's files are allowed: the gate then errs to refusing.
    let mut files = crate::predict::trial_merge(dir, head, &tip).unwrap_or_default();
    files.extend(session_files.iter().cloned());
    files.sort();
    files.dedup();
    let files = files.join("\n");
    git::run(dir, &["reset", "--hard", "--quiet", head])?;
    git::run(dir, &["clean", "-fd", "--quiet"])?;
    // Stops at the conflicts, which the resolved tree then replaces.
    let _ = git::run(dir, &["merge", "--no-commit", "--no-ff", &tip]);
    git::run(dir, &["read-tree", "-u", "--reset", merged])?;
    let agent = WithErrors {
        inner: agent,
        errors,
    };
    let outcome =
        crate::agent::run_gated_outcome(&agent, task, dir, &files, &files, head, &tip, &[])?;
    match outcome {
        Outcome::Resolved => Ok(Some(git::rev_parse(dir, "HEAD")?)),
        _ => Ok(None),
    }
}

/// Build what a session resolved, with one repair of a red build.
fn prove(
    dir: &Path,
    task: u64,
    head: &str,
    merged: String,
    files: &[String],
    agent: &dyn ConflictAgent,
    check: &BuildCheck<'_>,
) -> Result<Ahead, GitError> {
    let errors = match check(dir) {
        Checked::Passed => return Ok(Ahead::Resolved(merged)),
        Checked::Unchecked(why) => {
            return Ok(Ahead::Unchecked {
                commit: merged,
                why,
            })
        }
        Checked::Failed(errors) => errors,
    };
    let broken = |errors| Ahead::Broken {
        files: files.join("\n"),
        errors,
    };
    let Some(commit) = repair(dir, task, head, &merged, files, &errors, agent)? else {
        return Ok(broken(errors));
    };
    Ok(match check(dir) {
        Checked::Passed => Ahead::Resolved(commit),
        Checked::Unchecked(why) => Ahead::Unchecked { commit, why },
        Checked::Failed(errors) => broken(errors),
    })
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
    check: Option<&BuildCheck<'_>>,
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
    let watch = Watch {
        inner: agent,
        files: Mutex::default(),
    };
    let done = (|| {
        match git::catch_up_agent(dir, base_ref, json_union, known, &watch, task)? {
            CatchUp::UpToDate => Ok(Ahead::Current),
            CatchUp::Conflict(files) => Ok(Ahead::Refused(files)),
            CatchUp::Merged => {
                let merged = git::rev_parse(dir, "HEAD")?;
                // Only a merge commit on the task's head is kept (not a fast-forward to the base).
                let parent = git::rev_parse(dir, "HEAD^1").unwrap_or_default();
                if parent != head {
                    return Ok(Ahead::Current);
                }
                let files =
                    std::mem::take(&mut *watch.files.lock().unwrap_or_else(|e| e.into_inner()));
                let ahead = match check {
                    Some(check) if files.iter().any(|f| f.ends_with(".rs")) => {
                        prove(dir, task, head, merged, &files, agent, check)?
                    }
                    _ => Ahead::Resolved(merged),
                };
                if let Ahead::Resolved(c) | Ahead::Unchecked { commit: c, .. } = &ahead {
                    git::run(repo, &["update-ref", &ahead_ref(task, head), c])?;
                }
                Ok(ahead)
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
