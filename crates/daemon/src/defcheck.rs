// SPDX-License-Identifier: GPL-3.0-or-later

//! The merged `.mason/mason.toml` is read before it lands (task 3099).
//!
//! On 2026-12-17 two changes that each parsed alone both added `github_only = true` to one suite
//! table; their merge on develop had a duplicate key, the daemon refused the file on its next
//! reload and went on with the definition it had until the owner pushed a fix. Nothing on the way
//! to the base read the merged text. This reads it from the assembled batch tree (and from a
//! task's own branch at submit) with the same parse-and-validate step the reload uses
//! (`defs::check_text`), so a definition the daemon would refuse never reaches the base.

use crate::config::ProjectCfg;
use crate::daemon::Daemon;
use mason_landing::git;
use std::path::Path;

/// The definition's path in a project.
pub const PATH: &str = ".mason/mason.toml";

/// A definition that does not validate, and the tasks to send back for it.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    /// Members whose branches touch the definition.
    pub blamed: Vec<u64>,
    pub reason: String,
    pub feedback: String,
}

/// The first line of `problems` is enough for a reason; the feedback has them all.
fn joined(problems: &[String]) -> String {
    problems.join("\n")
}

/// Validate the definition in the assembled tree `wt` (`base_tip` .. `head`). `members` are the
/// batch's tasks and their heads. `None`: no definition in the tree, a valid one, or one that no
/// member touched (the base's own state is not a task's to fix).
pub fn check_batch(
    d: &Daemon,
    p: &ProjectCfg,
    wt: &Path,
    base_tip: &str,
    members: &[(u64, String)],
) -> Option<Refusal> {
    let text = std::fs::read_to_string(wt.join(PATH)).ok()?;
    let what = format!("{PATH} of the assembled batch");
    let problems = d.check_definition_text(p, &text, &what).err()?;
    let touching: Vec<u64> = members
        .iter()
        .filter(|(_, head)| touches(&p.path, base_tip, head))
        .map(|(id, _)| *id)
        .collect();
    if touching.is_empty() {
        return None;
    }
    let list = touching
        .iter()
        .map(|t| format!("#{t}"))
        .collect::<Vec<_>>()
        .join(", ");
    let text = joined(&problems);
    let (reason, whose) = if touching.len() > 1 {
        (
            format!(
                "the merge of the definition changes of {list} is not a valid {PATH}: {}",
                problems[0]
            ),
            format!(
                "The changes of tasks {list} to `{PATH}` each parse alone, but their merge produced an invalid definition, so the batch was refused before any suite ran and nothing was pushed."
            ),
        )
    } else {
        (
            format!("{PATH} is not valid in the batch: {}", problems[0]),
            format!(
                "Your change to `{PATH}` is not valid once merged with the base, so the batch was refused before any suite ran and nothing was pushed."
            ),
        )
    };
    Some(Refusal {
        blamed: touching,
        reason,
        feedback: format!(
            "{whose}\n{text}\nRebase on the base, fix `{PATH}` (the parser's line is above) and submit again."
        ),
    })
}

/// Does `head` change the definition relative to `base`?
fn try_touches(repo: &Path, base: &str, head: &str) -> Result<bool, git::GitError> {
    git::run(
        repo,
        &[
            "diff",
            "--name-only",
            &format!("{base}...{head}"),
            "--",
            PATH,
        ],
    )
    .map(|o| !o.trim().is_empty())
}

fn touches(repo: &Path, base: &str, head: &str) -> bool {
    try_touches(repo, base, head).unwrap_or(false)
}

/// At submit: the definition on a task's own branch, when the branch changes it. `Ok(None)`: no
/// change, or a valid one. `Err`: git failed (the caller waits out an environment failure).
pub fn check_branch(
    d: &Daemon,
    p: &ProjectCfg,
    branch: &str,
) -> Result<Option<Refusal>, git::GitError> {
    if !try_touches(&p.path, &p.base_ref(), branch)? {
        return Ok(None);
    }
    // The branch deletes the file: the built-in definition applies, nothing to read.
    if git::run(&p.path, &["ls-tree", branch, "--", PATH])?
        .trim()
        .is_empty()
    {
        return Ok(None);
    }
    let text = git::run(&p.path, &["show", &format!("{branch}:{PATH}")])?;
    let what = format!("{PATH} on {branch}");
    Ok(d.check_definition_text(p, &text, &what).err().map(|problems| Refusal {
        blamed: vec![],
        reason: format!("{PATH} is not valid: {}", problems[0]),
        feedback: format!(
            "Your change to `{PATH}` does not parse or validate, so the daemon would refuse it.\n{}\nFix it and submit again.",
            joined(&problems)
        ),
    }))
}
