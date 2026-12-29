// SPDX-License-Identifier: GPL-3.0-or-later

//! The definition path participates in impact selection only through its two versions.

use crate::config::ProjectCfg;
use crate::daemon::Daemon;
use mason_definition::definition_change::{definition_change_suites, Change, PATH};
use mason_definition::Capabilities;
use mason_landing::git;
use mason_testing::{ImpactMap, Selection};
use std::path::Path;

pub(crate) struct Impact {
    pub paths: Option<Vec<String>>,
    definition: Option<Result<Change, &'static str>>,
}

impl Impact {
    /// A paths-only query has no evidence about the definition.
    pub fn paths(paths: Option<Vec<String>>) -> Self {
        Self::read(paths, || Err("the definition versions are unavailable"))
    }

    fn read(
        mut paths: Option<Vec<String>>,
        classify: impl FnOnce() -> Result<Change, &'static str>,
    ) -> Self {
        let definition = paths
            .as_mut()
            .filter(|paths| paths.iter().any(|p| p == PATH))
            .map(|paths| {
                paths.retain(|p| p != PATH);
                classify()
            });
        Self { paths, definition }
    }

    pub fn between(
        repo: &Path,
        paths: Option<Vec<String>>,
        base: &str,
        head: &str,
        caps: &Capabilities,
    ) -> Self {
        Self::read(paths, || compare(repo, base, Some(head), caps))
    }

    pub fn worktree(
        repo: &Path,
        paths: Option<Vec<String>>,
        base: &str,
        caps: &Capabilities,
    ) -> Self {
        Self::read(paths, || {
            let from =
                merge_base(repo, base, "HEAD").map_err(|_| "the merge base is unavailable")?;
            compare(repo, &from, None, caps)
        })
    }

    pub fn task(d: &Daemon, project: &ProjectCfg, head: &str) -> (Option<Vec<String>>, Self) {
        let repo = &project.path;
        let Ok(base) = merge_base(repo, &project.base_ref(), head) else {
            return (None, Self::paths(None));
        };
        let paths = paths_between(repo, &base, head);
        let impact = Self::read(paths.clone(), || {
            compare(repo, &base, Some(head), &d.caps_for(project))
        });
        (paths, impact)
    }

    pub fn select(&self, map: &ImpactMap, available: &[String]) -> Selection {
        let Some(paths) = &self.paths else {
            return Selection::All;
        };
        if matches!(self.definition, Some(Err(_))) {
            return Selection::All;
        }
        match map.select(paths, available) {
            Selection::All => Selection::All,
            Selection::Some(ordinary) => Selection::Some(
                available
                    .iter()
                    .filter(|n| ordinary.contains(n) || self.whole(n))
                    .cloned()
                    .collect(),
            ),
        }
    }

    pub fn names(&self, map: &ImpactMap, available: Vec<String>) -> Vec<String> {
        match self.select(map, &available) {
            Selection::All => available,
            Selection::Some(names) => names,
        }
    }

    /// The original definition path stays in the coverage input on a failed classification.
    pub fn coverage_paths(&self, original: &[String]) -> Vec<String> {
        if self.change().is_some() {
            self.paths.clone().unwrap_or_default()
        } else {
            original.to_vec()
        }
    }

    pub fn view(
        &self,
        trusted: &mason_definition::Definition,
    ) -> Option<mason_definition::Definition> {
        let replacements = &self.change()?.replacements;
        if replacements.is_empty() {
            return None;
        }
        let mut view = trusted.clone();
        for suite in replacements.values() {
            if let Some(slot) = view
                .testing
                .suites
                .iter_mut()
                .find(|s| s.name == suite.name)
            {
                *slot = suite.clone();
            } else {
                view.testing.suites.push(suite.clone());
            }
        }
        Some(view)
    }

    pub fn changed_definition(&self) -> bool {
        self.definition.is_some()
    }

    pub fn change(&self) -> Option<&Change> {
        self.definition.as_ref()?.as_ref().ok()
    }

    pub fn whole(&self, name: &str) -> bool {
        self.change().is_some_and(|c| c.suites.contains_key(name))
    }

    pub fn why(&self, name: &str) -> Option<String> {
        let reasons = self.change()?.suites.get(name)?;
        Some(format!("definition: {}", reasons.join("; ")))
    }

    pub fn note(&self) -> Option<String> {
        match self.definition.as_ref()? {
            Ok(change) if change.reasons.is_empty() => None,
            Ok(change) => Some(format!("definition: {}", change.reasons.join("; "))),
            Err(why) => Some(format!("definition: {why}, so all suites are selected")),
        }
    }

    pub fn require_approval(&mut self, approves: impl FnOnce(&Change) -> bool) {
        if self.change().is_some_and(|change| !approves(change)) {
            self.definition = Some(Err("the definition change lacks approval at this head"));
        }
    }
}

pub(crate) fn has_definition(paths: Option<&[String]>) -> bool {
    paths.is_some_and(|paths| paths.iter().any(|p| p == PATH))
}

pub(crate) fn unchanged_definition(repo: &Path, base: &str, head: &str) -> bool {
    paths_between(repo, base, head).is_some_and(|paths| !has_definition(Some(&paths)))
}

#[track_caller]
pub(crate) fn merge_base(repo: &Path, base: &str, head: &str) -> Result<String, git::GitError> {
    git::run(repo, &["merge-base", base, head])
}

#[track_caller]
pub(crate) fn paths_between(repo: &Path, base: &str, head: &str) -> Option<Vec<String>> {
    diff_paths(repo, &[base, head]).ok()
}

/// Preserve the destination-only path list of `git diff --name-only`, while noticing a
/// definition renamed away. Its missing head blob requires the all-suite fallback.
#[track_caller]
pub(crate) fn diff_paths(repo: &Path, revisions: &[&str]) -> Result<Vec<String>, git::GitError> {
    let mut args = vec!["diff", "--name-status"];
    args.extend_from_slice(revisions);
    let out = git::run(repo, &args)?;
    let mut paths = Vec::new();
    for line in out.lines() {
        let Some((_, names)) = line.split_once('\t') else {
            continue;
        };
        let path = if let Some((from, to)) = names.split_once('\t') {
            if from == PATH {
                paths.push(PATH.to_owned());
            }
            to
        } else {
            names
        };
        paths.push(path.to_owned());
    }
    Ok(paths)
}

fn blob(repo: &Path, rev: &str) -> Result<String, &'static str> {
    let entry = git::run(repo, &["ls-tree", rev, "--", PATH])
        .map_err(|_| "a definition could not be read")?;
    let Some(mode) = entry.split_whitespace().next() else {
        return Err("a definition is missing");
    };
    if !matches!(mode, "100644" | "100755") {
        return Err("a definition is not a regular file");
    }
    git::run(repo, &["show", &format!("{rev}:{PATH}")])
        .map_err(|_| "a definition could not be read")
}

fn compare(
    repo: &Path,
    base: &str,
    head: Option<&str>,
    caps: &Capabilities,
) -> Result<Change, &'static str> {
    let before = blob(repo, base)?;
    let after = if let Some(rev) = head {
        blob(repo, rev)?
    } else {
        let path = repo.join(PATH);
        if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            return Err("the worktree definition is not a regular file");
        }
        std::fs::read_to_string(path).map_err(|_| "the worktree definition could not be read")?
    };
    // git's text interface decodes lossily. A replacement character is ambiguous.
    if before.contains('\u{fffd}') || after.contains('\u{fffd}') {
        return Err("a definition could not be read as UTF-8");
    }
    definition_change_suites(&before, &after, caps)
}

pub(crate) fn approved_head(d: &Daemon, task: u64, head: &str) -> bool {
    d.store.hold(task).ok().flatten().is_some_and(|h| {
        h.head == head
            && h.approved_by
                .as_deref()
                .is_some_and(|by| !crate::submit::is_reviewed_by(by))
            && !h.reasons.starts_with(crate::selfguard::RESOLUTION_HOLD)
    })
}

/// Match each candidate to an approved task head incorporated into the assembly. A resolution
/// can produce a new suite table, so mere membership in an approved task is insufficient.
pub(crate) fn approved_assembly(
    d: &Daemon,
    project: &ProjectCfg,
    members: &[mason_core::TaskId],
    head: &str,
    caps: &Capabilities,
    change: &Change,
) -> bool {
    let approved: Vec<_> = members
        .iter()
        .filter_map(|task| {
            let hold = d.store.hold(task.0).ok()??;
            if !approved_head(d, task.0, &hold.head)
                || !git::is_ancestor(&project.path, &hold.head, head)
            {
                return None;
            }
            let base = merge_base(&project.path, &project.base_ref(), &hold.head).ok()?;
            compare(&project.path, &base, Some(&hold.head), caps).ok()
        })
        .collect();
    change.covered_by(&approved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definition_change_unions_with_ordinary_paths() {
        let available = ["alpha", "beta", "gamma"].map(String::from);
        let map = ImpactMap {
            entries: vec![("src/**".into(), vec!["beta".into()])],
            ..Default::default()
        };
        let scoped = |paths: &[&str]| {
            Impact::read(
                Some(paths.iter().map(|p| (*p).to_owned()).collect()),
                || {
                    let mut change = Change::default();
                    change
                        .suites
                        .insert("alpha".into(), vec!["suite alpha command changed".into()]);
                    Ok(change)
                },
            )
        };
        let mixed = scoped(&[PATH, "src/lib.rs"]);
        assert_eq!(
            mixed.select(&map, &available),
            Selection::Some(available[..2].to_vec())
        );
        assert!(mixed.whole("alpha"));
        assert!(!mixed.whole("beta"));
        assert_eq!(
            mixed.coverage_paths(&[PATH.into(), "src/lib.rs".into()]),
            ["src/lib.rs"]
        );
        assert_eq!(
            scoped(&[PATH, "unmapped"]).select(&map, &available),
            Selection::All
        );
        assert_eq!(
            Impact::paths(Some(vec![PATH.into()])).select(&map, &available),
            Selection::All
        );
    }
}
