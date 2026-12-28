// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason task submit <branch>` (task 2202): a finished, hand-made branch goes through the
//! pipeline like any task, instead of being pushed to the base outside it.
//!
//! The branch is fetched and becomes the task's own branch (`mason/<project>/t<N>`, cut at the
//! fetched tip). The task starts at the definition's test step ([`crate::daemon::Daemon::entry_for`]
//! reads [`BRANCH`]), is reviewed by whatever review step the definition has after it (unless the
//! owner said `--no-review`, [`REVIEW`]) and lands by the project's landing mode. What it records
//! is kept as the task's overrides: who submitted it and from which branch.
//!
//! A branch that changes a protected path (`.github/workflows/**` included) passes
//! [`crate::selfguard::gate_submitted`] before its test step: it waits for the owner only under
//! `[self] holds = "owner"`. Once a person approved it, a remote run uses the workflows the
//! branch itself changed ([`workflows_from_branch`], decision 2019); without that, the base's.
//! Any other task gets its own only while they are the content a person approved
//! ([`branch_workflows`]).

use crate::daemon::{now_ms, Daemon};
use mason_core::*;
use mason_landing::git;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

/// The task override that names the branch the task adopted (its presence marks a submission).
pub const BRANCH: &str = "submit.branch";
/// The override that holds who submitted it.
pub const BY: &str = "submit.by";
/// `"1"` (the default) or `"0"`: whether the review step after the test step runs.
pub const REVIEW: &str = "submit.review";
/// The commit the branch was at when it was submitted.
pub const TIP: &str = "submit.tip";

/// A submission's refusal: an HTTP status and the words for the person who asked.
pub type Refusal = (u16, String);

/// Was this task made by `mason task submit`?
pub fn is_submitted(d: &Daemon, task: u64) -> bool {
    branch_of(d, task).is_some()
}

/// The branch a submitted task adopted.
pub fn branch_of(d: &Daemon, task: u64) -> Option<String> {
    d.store
        .task_overrides(task)
        .ok()?
        .into_iter()
        .find(|(k, _)| k == BRANCH)
        .map(|(_, v)| v)
}

/// Does the submitted task skip the definition's review step? (Only the owner can ask for it.)
pub fn skips_review(d: &Daemon, task: u64) -> bool {
    d.store
        .task_overrides(task)
        .unwrap_or_default()
        .iter()
        .any(|(k, v)| k == REVIEW && v == "0")
}

/// Which workflow files a remote run of a task gets (decision 2019).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BranchWorkflows {
    /// The base branch's.
    #[default]
    Base,
    /// The ones the branch changed, over the base's: an approved submitted task.
    Branch,
    /// The ones the branch changed, only while they are exactly these, the content a person
    /// approved ([`crate::remote::workflow_content`]).
    Approved(String),
}

/// What a run of `task` made from the worktree `wt` against `base_ref` gets. A submitted task:
/// its branch's once a person approved its protected changes, in advance (`mason task
/// approve-protected`) or for the diff that was held. Any other task: only while its workflow
/// files are the ones a person approved; anything that cannot be read is not approved.
pub fn branch_workflows(d: &Daemon, task: u64, wt: &Path, base_ref: &str) -> BranchWorkflows {
    if is_submitted(d, task) {
        let approved = d.store.protected_approval(task).ok().flatten().is_some()
            || d.store.hold(task).ok().flatten().is_some_and(|h| {
                h.approved_by
                    .as_deref()
                    .is_some_and(|by| !is_reviewed_by(by))
            });
        return if approved {
            BranchWorkflows::Branch
        } else {
            BranchWorkflows::Base
        };
    }
    match d.store.workflow_approval(task) {
        Ok(Some((approved, by)))
            if !is_reviewed_by(&by)
                && crate::remote::workflow_content(wt, base_ref).is_ok_and(|c| c == approved) =>
        {
            BranchWorkflows::Approved(approved)
        }
        _ => BranchWorkflows::Base,
    }
}

/// Does a run of `task` from its own worktree use the workflow files its branch changed?
pub fn workflows_from_branch(d: &Daemon, task: u64) -> bool {
    let project = d
        .world()
        .ok()
        .and_then(|w| w.tasks.get(&TaskId(task)).map(|t| t.project))
        .and_then(|p| d.project(p));
    project.is_some_and(|p| {
        branch_workflows(d, task, &p.worktree(&d.cfg, task), &p.base_ref()) != BranchWorkflows::Base
    })
}

/// A person approved `task`'s protected changes (`rev`: the commit they approved; `None`: they
/// turned the approval off): record the workflow files it changes there, so a later change to
/// them is not covered. A commit with no workflow change, or one that cannot be read, records
/// nothing and forgets what was recorded.
pub fn record_workflow_approval(
    d: &Daemon,
    task: u64,
    repo: &Path,
    base_ref: &str,
    rev: Option<&str>,
    who: &str,
) -> Result<(), String> {
    let content = rev
        .and_then(|rev| crate::remote::workflow_content_at(repo, base_ref, rev).ok())
        .filter(|c| !c.is_empty());
    // What `run_workflow` asks of a branch (task 4303): the approved state of its workflow
    // and `.mason/` files, for a person's approval only.
    let protected = rev
        .filter(|_| !is_reviewed_by(who))
        .and_then(|rev| crate::agentrun::protected_content_at(repo, base_ref, rev).ok())
        .unwrap_or_default();
    d.store
        .set_task_override(task, crate::agentrun::APPROVED, &protected, who, now_ms())
        .map_err(|e| e.to_string())?;
    d.store
        .set_workflow_approval(task, content.as_deref(), who, now_ms())
        .map_err(|e| e.to_string())
}

/// Who approves a hold that `holds = "review"` let through without a person
/// ([`crate::selfguard`]): not an approval that lets a branch's own workflows run.
pub const REVIEWED: &str = "review";

/// Starts the `approved_by` of a hold the trust reviewer approved (#2939): a model, not a person.
pub const REVIEWER_PREFIX: &str = "reviewer:";

/// Was this approval given by the review or the trust reviewer, not by a person?
pub fn is_reviewed_by(by: &str) -> bool {
    by == REVIEWED || by.starts_with(REVIEWER_PREFIX)
}

/// Is `branch` the name MASON gives a task's own branch in `project` (`mason/<project>/t<N>`)?
pub fn is_task_branch(project: &str, branch: &str) -> bool {
    branch
        .strip_prefix(&format!("mason/{project}/t"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

pub fn not_pushed(branch: &str, remote: &str) -> String {
    format!(
        "branch {branch:?} is not on {remote}: push it first (`git push {remote} {branch}`), then submit it again"
    )
}

pub fn no_such_branch(branch: &str) -> String {
    format!("there is no branch {branch:?} in the project's repository")
}

pub fn already_merged(branch: &str, base: &str) -> String {
    format!(
        "branch {branch:?} is already merged into {base} (it has no commit that {base} lacks), so there is nothing to land"
    )
}

pub fn in_task_worktree(branch: &str) -> String {
    format!(
        "branch {branch:?} belongs to a MASON task (it is a task's branch, or is checked out in a task's worktree); \
         that task lands it. Submit a branch of your own"
    )
}

pub fn bad_name(branch: &str) -> String {
    format!("{branch:?} is not a branch name")
}

/// The task text of a submission: what it is and what it holds.
pub fn body_text(branch: &str, by: &str, base: &str, log: &str, extra: &str) -> String {
    let mut s = format!(
        "Hand-made branch `{branch}` submitted by {} with `mason task submit`. It starts at the test step and \
         lands by the project's landing mode.\n\nCommits not yet on {base}:\n{log}\n",
        if by.is_empty() { "an unnamed user" } else { by }
    );
    if !extra.trim().is_empty() {
        s.push('\n');
        s.push_str(extra.trim());
        s.push('\n');
    }
    s
}

/// Everything `submit` needs of the request, parsed.
pub struct Request {
    pub branch: String,
    pub title: Option<String>,
    pub body: String,
    pub review: bool,
}

pub fn parse_request(b: &Value) -> Result<Request, String> {
    let branch = b["branch"].as_str().unwrap_or_default().trim().to_string();
    if branch.is_empty() {
        return Err("give the branch to submit".into());
    }
    if !git::valid_branch(&branch) {
        return Err(bad_name(&branch));
    }
    Ok(Request {
        branch,
        title: b["title"]
            .as_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(String::from),
        body: b["body"].as_str().unwrap_or_default().to_string(),
        review: b["review"].as_bool().unwrap_or(true),
    })
}

/// Submit the branch of `req` in project `pid` as `who`. Every refusal is a message, and
/// nothing is filed unless the branch passed them all.
pub fn submit(d: &Arc<Daemon>, pid: ProjectId, req: &Request, who: &str) -> Result<Value, Refusal> {
    let p = d
        .project(pid)
        .ok_or((404, "the project is gone".to_string()))?
        .clone();
    let branch = req.branch.as_str();
    if is_task_branch(&p.id, branch) {
        return Err((409, in_task_worktree(branch)));
    }
    let wt_root = d.cfg.worktrees_dir();
    if git::worktrees(&p.path)
        .unwrap_or_default()
        .iter()
        .any(|(path, b)| b.as_deref() == Some(branch) && path.starts_with(&wt_root))
    {
        return Err((409, in_task_worktree(branch)));
    }
    // The tip: what the remote has now. Without a remote the project's own branch is all there is.
    let tip = match &p.remote {
        Some(remote) => {
            git::run(&p.path, &["fetch", "--prune", remote])
                .map_err(|e| (502, format!("cannot fetch {remote}: {e}")))?;
            git::rev_parse(&p.path, &format!("refs/remotes/{remote}/{branch}"))
                .map_err(|_| (404, not_pushed(branch, remote)))?
        }
        None => {
            if !git::branch_exists(&p.path, branch) {
                return Err((404, no_such_branch(branch)));
            }
            git::rev_parse(&p.path, &format!("refs/heads/{branch}"))
                .map_err(|_| (404, no_such_branch(branch)))?
        }
    };
    let base = p.base_ref();
    let ahead = git::commits_ahead(&p.path, &base, &tip).unwrap_or(0);
    if ahead == 0 || git::is_ancestor(&p.path, &tip, &base) {
        return Err((409, already_merged(branch, &base)));
    }
    let title = match &req.title {
        Some(t) => t.clone(),
        None => git::run(&p.path, &["log", "-1", "--format=%s", &tip])
            .map(|s| s.trim().to_string())
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("Land branch {branch}")),
    };
    let log = git::run(
        &p.path,
        &[
            "log",
            "--format=- %h %s",
            "-n",
            "30",
            &format!("{base}..{tip}"),
        ],
    )
    .unwrap_or_default();
    let body = body_text(branch, who, &base, log.trim(), &req.body);
    let filing = json!({
        "title": title,
        "body": body,
        "explored": true,
        "priority": "normal",
    });
    // Nothing may admit the task between its filing and the branch it adopts: a step would
    // start from the base.
    d.with_admission_held(|| {
        let (task, _) =
            crate::http::file_request(d, pid, &filing, TrustSource::Owner).map_err(|(c, j)| {
                (
                    c.as_u16(),
                    j.0["error"].as_str().unwrap_or("refused").to_string(),
                )
            })?;
        let task = task.ok_or((500, "the task was not created".to_string()))?;
        let own = p.branch(task);
        let made = git::run(&p.path, &["branch", &own, &tip]);
        if let Err(e) = made {
            let _ = d.emit(EventKind::Canceled {
                task: TaskId(task),
                delete_branch: true,
            });
            return Err((500, format!("cannot make {own} from {branch}: {e}")));
        }
        let now = now_ms();
        let by = if who.is_empty() { "unknown" } else { who };
        for (k, v) in [
            (BRANCH, branch),
            (BY, by),
            (TIP, tip.as_str()),
            (REVIEW, if req.review { "1" } else { "0" }),
        ] {
            d.store
                .set_task_override(task, k, v, by, now)
                .map_err(|e| (500, e.to_string()))?;
        }
        Ok(json!({
            "task": task,
            "branch": branch,
            "task_branch": own,
            "tip": tip,
            "submitted_by": by,
            "review": req.review,
        }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_branches_are_recognized() {
        assert!(is_task_branch("mason", "mason/mason/t12"));
        assert!(!is_task_branch("mason", "mason/mason/t"));
        assert!(!is_task_branch("mason", "mason/mason/tx"));
        assert!(!is_task_branch("mason", "mason/star/t12"));
        assert!(!is_task_branch("mason", "feature/t12"));
    }

    #[test]
    fn refusals_say_what_to_do() {
        assert!(not_pushed("b", "origin").contains("git push origin b"));
        assert!(
            already_merged("b", "origin/develop").contains("already merged into origin/develop")
        );
        assert!(in_task_worktree("b").contains("belongs to a MASON task"));
        assert!(no_such_branch("b").contains("no branch"));
    }

    #[test]
    fn a_request_needs_a_valid_branch() {
        assert!(parse_request(&json!({})).is_err());
        assert!(parse_request(&json!({"branch": "a b"})).is_err());
        let r =
            parse_request(&json!({"branch": "fix/x", "title": " T ", "review": false})).unwrap();
        assert_eq!(
            (r.branch.as_str(), r.title.as_deref(), r.review),
            ("fix/x", Some("T"), false)
        );
        assert!(parse_request(&json!({"branch": "fix/x"})).unwrap().review);
    }

    #[test]
    fn the_body_names_the_branch_and_the_submitter() {
        let t = body_text("fix/x", "ann", "origin/develop", "- abc1234 fix", "More.");
        assert!(
            t.contains("`fix/x`")
                && t.contains("ann")
                && t.contains("abc1234")
                && t.ends_with("More.\n")
        );
        assert!(body_text("b", "", "o/d", "", "").contains("an unnamed user"));
    }
}
