// SPDX-License-Identifier: GPL-3.0-or-later

//! The one gate every conflict resolution passes before it is committed (task 2393).
//!
//! A resolver (a `resolver` command, the built-in agent, the JSON and known-file resolvers)
//! edits the worktree of a merge in progress. Only the conflicted files may differ from what
//! git merges on its own; anything else (an edited unconflicted file, a new file, a commit the
//! resolver made itself) is refused, and the caller puts the tree back.

use crate::git;
use std::path::Path;
use std::process::Command;

/// What the gate says about a resolution it will not commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Conflict markers are left, or the tree could not be staged or committed.
    Unresolved,
    /// Files outside the conflict differ from the clean merge, or the history is not one merge
    /// commit of `before` and `theirs`.
    Outside(String),
}

impl Refusal {
    /// The note for the batch and the resolver log.
    pub fn note(&self) -> String {
        match self {
            Refusal::Unresolved => "left conflict markers or could not be committed".into(),
            Refusal::Outside(what) => format!("edited files outside the conflict: {what}"),
        }
    }
}

/// The tree git merges on its own (conflicted files hold markers), or `None` if it cannot say.
fn clean_tree(wt: &Path, before: &str, theirs: &str) -> Option<String> {
    let out = Command::new(git::program())
        .args(["merge-tree", "--write-tree", before, theirs])
        .current_dir(wt)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .ok()?;
    // Exit 1 means conflicts; the tree is still the first line.
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next()?.trim();
    (out.status.code().is_some_and(|c| c <= 1) && first.len() >= 40).then(|| first.to_string())
}

/// Paths in `tree` that differ from the clean merge and are not in `files`.
fn outside_tree(
    wt: &Path,
    before: &str,
    theirs: &str,
    tree: &str,
    files: &[String],
) -> Result<Vec<String>, Refusal> {
    let Some(clean) = clean_tree(wt, before, theirs) else {
        return Err(Refusal::Outside(
            "the clean merge could not be computed".into(),
        ));
    };
    let diff = git::run(wt, &["diff", "--name-only", &clean, tree])
        .map_err(|_| Refusal::Outside("the trees could not be compared".into()))?;
    Ok(diff
        .lines()
        .map(str::trim)
        .filter(|p| !p.is_empty() && !files.iter().any(|f| f == p))
        .map(String::from)
        .collect())
}

/// Parse the conflicted file list.
pub fn file_list(files: &str) -> Vec<String> {
    files
        .lines()
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .map(String::from)
        .collect()
}

/// After a resolution of the merge of `theirs` onto `before` (the head before the merge):
/// stage the conflicted `files` only, refuse markers, anything outside the conflict and any
/// history but one merge commit, and commit. On `Err` the tree is as the resolver left it: the
/// caller resets to `before` and cleans.
pub fn conclude(wt: &Path, before: &str, theirs: &str, files: &[String]) -> Result<(), Refusal> {
    let merging = git::ok(wt, &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"]);
    if merging {
        let mut args = vec!["add", "--"];
        args.extend(files.iter().map(String::as_str));
        if git::run(wt, &args).is_err() {
            return Err(Refusal::Unresolved);
        }
        if git::run(wt, &["diff", "--cached", "--check"])
            .is_err_and(|e| e.stderr.contains("conflict marker"))
        {
            return Err(Refusal::Unresolved);
        }
        // Before the commit: what the index would commit must be the clean merge but for `files`.
        let tree = git::run(wt, &["write-tree"]).map_err(|_| Refusal::Unresolved)?;
        let extra = outside_tree(wt, before, theirs, tree.trim(), files)?;
        if !extra.is_empty() {
            return Err(Refusal::Outside(extra.join(", ")));
        }
        if git::run(wt, &["commit", "--no-edit"]).is_err() {
            return Err(Refusal::Unresolved);
        }
    }
    // Exactly one new commit, a merge of `before` and `theirs`: covers a resolver that
    // committed itself, once or many times.
    let head = git::run(wt, &["rev-parse", "HEAD"]).map_err(|_| Refusal::Unresolved)?;
    let parents = git::run(wt, &["rev-list", "--parents", "-n", "1", "HEAD"])
        .map_err(|_| Refusal::Unresolved)?;
    let parents: Vec<&str> = parents.split_whitespace().skip(1).collect();
    let before = git::rev_parse(wt, before).map_err(|_| Refusal::Unresolved)?;
    let theirs = git::rev_parse(wt, theirs).map_err(|_| Refusal::Unresolved)?;
    let new = git::run(
        wt,
        &[
            "rev-list",
            "--first-parent",
            "--count",
            &format!("{before}..{}", head.trim()),
        ],
    )
    .unwrap_or_default();
    if parents != [before.trim(), theirs.trim()] || new.trim() != "1" {
        return Err(Refusal::Outside(
            "the result is not one merge commit of the two sides".into(),
        ));
    }
    if !merging {
        let tree = format!("{}^{{tree}}", head.trim());
        let extra = outside_tree(wt, before.trim(), theirs.trim(), &tree, files)?;
        if !extra.is_empty() {
            return Err(Refusal::Outside(extra.join(", ")));
        }
    }
    // Files left behind that the commit does not hold.
    let mut left: Vec<String> = vec![];
    for args in [
        &[
            "--no-optional-locks",
            "ls-files",
            "--others",
            "--exclude-standard",
        ][..],
        &["--no-optional-locks", "diff", "--name-only", "HEAD"][..],
    ] {
        let out = git::run(wt, args).unwrap_or_default();
        left.extend(
            out.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(String::from),
        );
    }
    if !left.is_empty() {
        return Err(Refusal::Outside(left.join(", ")));
    }
    Ok(())
}
