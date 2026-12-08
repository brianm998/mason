// SPDX-License-Identifier: GPL-3.0-or-later

//! Release accounting (#1686): what has landed since a tag, what is still in flight, and what
//! waits on a person, for one train. No I/O: the daemon reads the git history and the store
//! and hands the values in.
//!
//! A change counts for a train when one of its files is inside the train's scope and the
//! change is not a version bump. A task whose files cannot be placed counts for every train.

use crate::config::{Scope, Train};

/// One first-parent commit of a range: the merge of a task, or a commit made outside the
/// pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub sha: String,
    pub subject: String,
    /// The files the commit changes against its first parent.
    pub files: Vec<String>,
    /// The task whose merge it is, from the merge subject.
    pub task: Option<u64>,
}

/// Where a task's changes are predicted to be, from the first source that has an answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Placement {
    /// The plan's file list.
    pub files: Vec<String>,
    /// The branch diff so far.
    pub branch_files: Vec<String>,
}

impl Placement {
    /// The files to judge by, or `None` when the task cannot be placed.
    pub fn known(&self) -> Option<&[String]> {
        if !self.files.is_empty() {
            Some(&self.files)
        } else if !self.branch_files.is_empty() {
            Some(&self.branch_files)
        } else {
            None
        }
    }

    /// Would the task ship in `train`? An unplaced task counts for every train.
    pub fn counts_for(&self, train: &Train) -> bool {
        match self.known() {
            None => true,
            Some(files) => touches(train, files),
        }
    }
}

/// Why a task waits on a person.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    NeedsAttention,
    Decision,
    Proposed,
    OwnerAction,
    Held,
}

impl Group {
    pub fn name(self) -> &'static str {
        match self {
            Group::NeedsAttention => "needs-attention",
            Group::Decision => "decision",
            Group::Proposed => "proposed",
            Group::OwnerAction => "owner-action",
            Group::Held => "held",
        }
    }
}

/// A task waiting on a person, with the blocker chain that holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiter {
    pub task: u64,
    pub group: Group,
    pub chain: Vec<u64>,
    pub placement: Placement,
}

/// What landed in a range.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Landed {
    /// Task numbers, ascending.
    pub tasks: Vec<u64>,
    /// Commits with no task: their short subjects.
    pub untasked: Vec<String>,
}

/// An in-flight task and where it is predicted to land.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pred {
    pub task: u64,
    pub placement: Placement,
}

/// The numbers of one train.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Account {
    pub since_public: Landed,
    pub since_build: Landed,
    pub in_flight: Vec<u64>,
    pub waiting: Vec<Waiter>,
}

/// `*` within a path segment, `**` across segments, `?` one character.
fn glob(g: &str, path: &str) -> bool {
    let g: Vec<&str> = g.trim_start_matches("./").split('/').collect();
    let p: Vec<&str> = path.trim_start_matches("./").split('/').collect();
    segs(&g, &p)
}

fn segs(g: &[&str], p: &[&str]) -> bool {
    match g.split_first() {
        None => p.is_empty(),
        Some((&"**", rest)) => (0..=p.len()).any(|n| segs(rest, &p[n..])),
        Some((first, rest)) => match p.split_first() {
            Some((seg, prest)) => seg_match(first, seg) && segs(rest, prest),
            None => false,
        },
    }
}

fn seg_match(g: &str, s: &str) -> bool {
    fn go(g: &[char], s: &[char]) -> bool {
        match g.split_first() {
            None => s.is_empty(),
            Some(('*', rest)) => (0..=s.len()).any(|n| go(rest, &s[n..])),
            Some(('?', rest)) => !s.is_empty() && go(rest, &s[1..]),
            Some((c, rest)) => s.first() == Some(c) && go(rest, &s[1..]),
        }
    }
    let (g, s): (Vec<char>, Vec<char>) = (g.chars().collect(), s.chars().collect());
    go(&g, &s)
}

/// A pattern names a file, a glob, or a directory (`desktop` owns `desktop/a/b`).
fn matches(g: &str, path: &str) -> bool {
    let dir = format!("{}/**", g.trim_end_matches('/'));
    glob(g, path) || glob(&dir, path)
}

/// Is `path` inside the scope? A train with no scope owns every path.
pub fn in_scope(scope: Option<&Scope>, path: &str) -> bool {
    match scope {
        None => true,
        Some(s) => {
            s.paths.iter().any(|g| matches(g, path)) && !s.exclude.iter().any(|g| matches(g, path))
        }
    }
}

/// Does any of `files` lie in the train's scope?
pub fn touches(train: &Train, files: &[String]) -> bool {
    files.iter().any(|f| in_scope(train.scope.as_ref(), f))
}

/// A commit that only writes the train's version files.
pub fn is_bump(train: &Train, files: &[String]) -> bool {
    !files.is_empty()
        && files
            .iter()
            .all(|f| train.version.files.iter().any(|r| r.path == *f))
}

/// What landed in `commits` (a first-parent range) that the train's users would get.
pub fn landed(train: &Train, commits: &[Commit]) -> Landed {
    let mut out = Landed::default();
    for c in commits {
        if !touches(train, &c.files) || is_bump(train, &c.files) {
            continue;
        }
        match c.task {
            Some(t) => {
                if !out.tasks.contains(&t) {
                    out.tasks.push(t);
                }
            }
            None => out.untasked.push(c.subject.clone()),
        }
    }
    out.tasks.sort_unstable();
    out
}

/// The in-flight tasks that would ship in `train`, ascending.
pub fn in_flight(train: &Train, preds: &[Pred]) -> Vec<u64> {
    let mut v: Vec<u64> = preds
        .iter()
        .filter(|p| p.placement.counts_for(train))
        .map(|p| p.task)
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// The waiting tasks that belong to `train`, ascending. They are listed, never counted
/// against a release.
pub fn waiting(train: &Train, waiters: &[Waiter]) -> Vec<Waiter> {
    let mut v: Vec<Waiter> = waiters
        .iter()
        .filter(|w| w.placement.counts_for(train))
        .cloned()
        .collect();
    v.sort_by_key(|w| (w.task, w.group));
    v
}

/// All four numbers of one train.
pub fn account(
    train: &Train,
    since_public: &[Commit],
    since_build: &[Commit],
    preds: &[Pred],
    waiters: &[Waiter],
) -> Account {
    Account {
        since_public: landed(train, since_public),
        since_build: landed(train, since_build),
        in_flight: in_flight(train, preds),
        waiting: waiting(train, waiters),
    }
}

#[cfg(test)]
mod tests {
    use super::glob;

    #[test]
    fn globs() {
        for (g, p, want) in [
            ("src/**", "src/a/b.rs", true),
            ("src/**", "docs/a.md", false),
            ("**/*.md", "a/b/c.md", true),
            ("**/*.md", "c.md", true),
            ("*.md", "a/c.md", false),
            ("src/*.rs", "src/a/b.rs", false),
            ("a?c", "abc", true),
            ("a?c", "ac", false),
            ("./src/**", "src/x", true),
            ("**", "anything/at/all", true),
        ] {
            assert_eq!(glob(g, p), want, "{g} vs {p}");
        }
    }
}
