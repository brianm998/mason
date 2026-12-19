// SPDX-License-Identifier: GPL-3.0-or-later

//! The built-in conflict resolver (task 2099): a short, time-limited agent session that edits
//! the conflicted files of a merge in progress. The landing crate only frames the request and
//! gates the result; the session itself is the daemon's ([`ConflictAgent`]).
//!
//! The gate is the one every resolver passes: no conflict marker left, the merge committed, and
//! the dropped-line audit finds every line the base landed still there. Anything else sets the
//! merge aside exactly as a resolver that failed does, so the task is deferred or sent back to
//! development as before.

use crate::audit::{self, Dropped, Removal};
use crate::git::{self, GitError};
use std::path::Path;
use std::time::Duration;

/// How long the session may run. `MASON_CONFLICT_AGENT_TIMEOUT_SECS` changes it.
pub fn deadline() -> Duration {
    std::env::var("MASON_CONFLICT_AGENT_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|s| *s > 0.0)
        .map_or(Duration::from_secs(20 * 60), Duration::from_secs_f64)
}

/// What the session is asked to do.
#[derive(Clone, Debug)]
pub struct Request<'a> {
    pub task: u64,
    /// The worktree with the merge in progress.
    pub wt: &'a Path,
    /// The conflicted files, relative to `wt`.
    pub files: Vec<String>,
    /// Both sides' diffs and the conflict hunks; the agent adds the task's plan.
    pub context: String,
    pub deadline: Duration,
}

/// How the session ended (before the gate looks at what it left).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    Done,
    TimedOut,
    Failed(String),
    /// The caller stopped the session on purpose (the batch was abandoned, say).
    Stopped(String),
}

/// What became of a resolution attempt: recorded so the success rate is visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The gate passed: the merge is committed.
    Resolved,
    /// The session finished but left markers or an uncommittable tree.
    Unresolved,
    /// The dropped-line audit found landed lines missing.
    AuditRefused,
    /// The resolution edited files outside the conflict, or made more than one commit.
    ScopeRefused,
    TimedOut,
    /// The session could not run or reported a failure.
    Failed,
}

impl Outcome {
    pub fn name(self) -> &'static str {
        match self {
            Outcome::Resolved => "resolved",
            Outcome::Unresolved => "unresolved",
            Outcome::AuditRefused => "audit-refused",
            Outcome::ScopeRefused => "scope-refused",
            Outcome::TimedOut => "timed-out",
            Outcome::Failed => "failed",
        }
    }
}

/// The session. It edits the conflicted files in `req.wt` and nothing else.
pub trait ConflictAgent: Send + Sync + std::fmt::Debug {
    fn resolve(&self, req: &Request<'_>) -> End;
    /// Called once per attempt with its outcome.
    fn record(&self, _task: u64, _files: &[String], _outcome: Outcome) {}
}

const PART_LIMIT: usize = 24_000;

fn clip(mut s: String) -> String {
    if s.len() > PART_LIMIT {
        let mut at = PART_LIMIT;
        while !s.is_char_boundary(at) {
            at -= 1;
        }
        s.truncate(at);
        s.push_str("\n… (cut)\n");
    }
    s
}

/// The context for a merge in progress in `wt`: what each side changed in the conflicted files,
/// and the files as they stand with markers.
pub fn context(wt: &Path, files: &[String]) -> String {
    let mut out = String::new();
    let base = git::run(wt, &["merge-base", "HEAD", "MERGE_HEAD"])
        .unwrap_or_default()
        .trim()
        .to_string();
    for (title, to) in [
        (
            "The base side (what landed since the branch was cut)",
            "HEAD",
        ),
        ("The task's side", "MERGE_HEAD"),
    ] {
        let mut args = vec!["diff".to_string(), format!("{base}..{to}"), "--".into()];
        args.extend(files.iter().cloned());
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        let d = git::run(wt, &a).unwrap_or_default();
        out.push_str(&format!("## {title}\n```diff\n{}\n```\n\n", clip(d)));
    }
    out.push_str("## The conflicted files, with markers\n");
    for f in files {
        let body = std::fs::read_to_string(wt.join(f)).unwrap_or_default();
        out.push_str(&format!("### {f}\n```\n{}\n```\n\n", clip(body)));
    }
    out
}

/// The standing instructions of the session.
pub const INSTRUCTIONS: &str = "A merge of one task's branch into the base conflicts. Edit only \
the conflicted files listed below so that no conflict marker remains and the result keeps what \
BOTH sides meant: every line the base side added must still be there unless the task's side \
deliberately replaced it. Do not run git, builds or tests, and do not touch any other file. \
Stop when the files are resolved.";

/// Run the session on the merge in progress and gate what it left. `removes` are base lines the
/// task removes on purpose; `task_head` is the task's pinned commit and `base_tip` the commit
/// the merge is onto.
pub fn run_gated(
    agent: &dyn ConflictAgent,
    task: u64,
    wt: &Path,
    files: &str,
    task_head: &str,
    base_tip: &str,
    removes: &[Removal],
) -> Result<bool, GitError> {
    run_gated_in(agent, task, wt, files, files, task_head, base_tip, removes)
}

/// [`run_gated`] where `allowed` (newline-separated) are all the files the resolution may
/// differ in from the clean merge, `files` being those the session is asked to edit: earlier
/// resolvers may have settled the others.
#[allow(clippy::too_many_arguments)]
pub fn run_gated_in(
    agent: &dyn ConflictAgent,
    task: u64,
    wt: &Path,
    files: &str,
    allowed: &str,
    task_head: &str,
    base_tip: &str,
    removes: &[Removal],
) -> Result<bool, GitError> {
    run_gated_outcome(
        agent, task, wt, files, allowed, task_head, base_tip, removes,
    )
    .map(|o| o == Outcome::Resolved)
}

/// [`run_gated_in`] saying how the attempt ended (task 2818).
#[allow(clippy::too_many_arguments)]
pub fn run_gated_outcome(
    agent: &dyn ConflictAgent,
    task: u64,
    wt: &Path,
    files: &str,
    allowed: &str,
    task_head: &str,
    base_tip: &str,
    removes: &[Removal],
) -> Result<Outcome, GitError> {
    let allowed = crate::gate::file_list(allowed);
    let list: Vec<String> = files
        .lines()
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .map(String::from)
        .collect();
    let before = git::rev_parse(wt, "HEAD")?;
    // Read before the session runs: a session that commits itself removes MERGE_HEAD.
    let theirs = git::run(wt, &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"])
        .unwrap_or_default()
        .trim()
        .to_string();
    let req = Request {
        task,
        wt,
        context: context(wt, &list),
        files: list.clone(),
        deadline: deadline(),
    };
    let outcome = match agent.resolve(&req) {
        End::TimedOut => Outcome::TimedOut,
        End::Failed(_) | End::Stopped(_) => Outcome::Failed,
        End::Done => {
            let gate = if theirs.is_empty() {
                Err(crate::gate::Refusal::Unresolved)
            } else {
                crate::gate::conclude(wt, &before, &theirs, &allowed)
            };
            if let Err(refusal) = gate {
                // Undo whatever the session or the gate committed: the merge is set aside.
                git::run(wt, &["reset", "--hard", "--quiet", &before])?;
                git::run(wt, &["clean", "-fd", "--quiet"])?;
                match refusal {
                    crate::gate::Refusal::Unresolved => Outcome::Unresolved,
                    crate::gate::Refusal::Outside(_) => Outcome::ScopeRefused,
                }
            } else {
                let mb = git::run(wt, &["merge-base", task_head, base_tip])?;
                let lines: Vec<Dropped> =
                    audit::audit(wt, &mb, base_tip, task_head, None, "HEAD", removes)?;
                if lines.is_empty() {
                    Outcome::Resolved
                } else {
                    // Undo the commit the gate made: the merge is set aside as a failed one.
                    git::run(wt, &["reset", "--hard", "--quiet", &before])?;
                    git::run(wt, &["clean", "-fd", "--quiet"])?;
                    Outcome::AuditRefused
                }
            }
        }
    };
    agent.record(task, &list, outcome);
    Ok(outcome)
}

/// The refusal for a session that made no commit at all: nothing was repaired, and nothing was
/// refused by the gate either.
pub const NO_REPAIR: &str = "no repair was made";

/// Gate the history and size of a fix commit before checking what it changed.
/// Return the pinned fix head for all subsequent checks and verification.
pub fn fix_commit(
    wt: &Path,
    branch: &str,
    before: &str,
    max_lines: usize,
) -> Result<String, String> {
    let run = |args: &[&str]| git::run(wt, args).map_err(|e| e.to_string());
    if run(&["symbolic-ref", "--short", "HEAD"])?.trim() != branch {
        return Err("the session left the integration branch".into());
    }
    let head = run(&["rev-parse", "HEAD"])?.trim().to_string();
    let parents = run(&["rev-list", "--parents", "-n", "1", &head])?;
    if head == before {
        return Err(NO_REPAIR.into());
    }
    if !parents.split_whitespace().eq([head.as_str(), before]) {
        return Err("the repair must be exactly one commit on top of the assembled batch".into());
    }
    if !run(&["status", "--porcelain", "--untracked-files=all"])?.is_empty() {
        return Err("the repair left uncommitted files".into());
    }
    let stat = run(&[
        "diff",
        "--numstat",
        "-z",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        before,
        &head,
    ])?;
    let mut size = 0usize;
    for entry in stat.split_terminator('\0') {
        let mut columns = entry.splitn(3, '\t');
        for count in columns.by_ref().take(2) {
            size = size.saturating_add(
                count
                    .parse::<usize>()
                    .map_err(|_| "the repair changes a binary file")?,
            );
        }
        // Count even a mode-only change or an empty file against the budget.
        size = size.saturating_add(usize::from(entry.starts_with("0\t0\t")));
    }
    if size == 0 || size > max_lines {
        return Err(format!(
            "the repair changes {size} lines (allowed 1 to {max_lines})"
        ));
    }
    Ok(head)
}

#[cfg(test)]
mod fix_commit_tests {
    use super::*;

    fn git_in(dir: &Path, args: &[&str]) -> String {
        git::run(dir, args).unwrap()
    }

    fn repo() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path();
        git_in(wt, &["init", "--quiet", "-b", "batch"]);
        git_in(wt, &["config", "user.email", "t@example.com"]);
        git_in(wt, &["config", "user.name", "t"]);
        std::fs::write(wt.join("a"), "0\n").unwrap();
        git_in(wt, &["add", "."]);
        git_in(wt, &["commit", "--quiet", "-m", "base"]);
        let before = git_in(wt, &["rev-parse", "HEAD"]).trim().to_string();
        (dir, before)
    }

    fn commit(wt: &Path, text: &str) {
        std::fs::write(wt.join("a"), text).unwrap();
        git_in(wt, &["commit", "--quiet", "-am", text]);
    }

    #[test]
    fn a_session_with_no_commit_is_no_repair_not_a_gate_refusal() {
        let (dir, before) = repo();
        let err = fix_commit(dir.path(), "batch", &before, 100).unwrap_err();
        assert_eq!(err, NO_REPAIR);
    }

    #[test]
    fn two_commits_are_still_refused() {
        let (dir, before) = repo();
        commit(dir.path(), "1\n");
        commit(dir.path(), "2\n");
        let err = fix_commit(dir.path(), "batch", &before, 100).unwrap_err();
        assert!(err.contains("exactly one commit"), "{err}");
        assert_ne!(err, NO_REPAIR);
    }
}
