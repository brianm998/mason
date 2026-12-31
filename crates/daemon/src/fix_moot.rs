// SPDX-License-Identifier: GPL-3.0-or-later

//! Fix tasks for a red that develop has since fixed (task 3430).
//!
//! Two things went wrong when a red was fixed directly on develop: a task branched before the
//! fix kept reporting the old merge base, so a cancelled fix task was filed again; and an open
//! fix task kept going after its test was green at the base tip. Both are decided by the same
//! evidence: a recorded baseline at a commit that descends from the red's base, where the test
//! ran and passed (`Store::baseline_green_bases`).
//!
//! - [`known_fixed`] is what the filers ask before filing: a terminal fix task for the test
//!   exists and the test is green at a descendant of the red's base. A red at a base that is the
//!   green one or comes after it is a regression and is filed as before.
//! - [`sweep`] closes the other way: an open fix task whose every named test is green at a
//!   descendant of its red base is cancelled while it is queued or exploring, and told in its
//!   body and next prompt while it is developing or later.
//!
//! A named exit script that existed at the red's base and is gone from the base tip is settled
//! too (task 3935): it never runs again, so it never turns green. A started task whose tests are
//! all such scripts, and whose branch holds nothing but them and its own notes, is cancelled.
//!
//! Both log a `fix_moot` intervention.

use crate::daemon::Daemon;
use mason_core::{EventKind, ProjectId, State, Task};
use mason_landing::git;
use std::path::Path;
use std::sync::Arc;

/// The line a fix task is given when its red is already fixed.
pub fn moot_line(sha: &str) -> String {
    format!("Fixed on develop at {sha} (test green there).")
}

/// Is `b` a descendant of `a` (and not `a`)?
fn after(d: &Daemon, project: ProjectId, a: &str, b: &str) -> bool {
    if a == b || a.is_empty() || b.is_empty() {
        return false;
    }
    d.project(project)
        .is_some_and(|p| git::is_ancestor(&p.path, a, b))
}

/// The commit where `test` is green and which comes after `base`, if there is one.
fn green_after(d: &Daemon, project: ProjectId, base: &str, test: &str) -> Option<String> {
    d.store
        .baseline_green_bases(test)
        .unwrap_or_default()
        .into_iter()
        .find(|g| after(d, project, base, g))
}

/// Is `base` after a commit where the test was green? Then a red there is a regression, not an
/// old sighting, and nothing is excused.
fn regressed(d: &Daemon, project: ProjectId, base: &str, test: &str) -> bool {
    d.store
        .baseline_green_bases(test)
        .unwrap_or_default()
        .iter()
        .any(|g| after(d, project, g, base))
}

/// A commit on the base that comes after every one of `seen`, where `test` is green and at or
/// after which no recorded run had it red.
pub(crate) fn green_since(
    d: &Daemon,
    project: ProjectId,
    seen: &[String],
    test: &str,
) -> Option<String> {
    let p = d.project(project)?;
    let reds = d.store.baseline_red_bases(test).ok()?;
    d.store
        .baseline_green_bases(test)
        .unwrap_or_default()
        .into_iter()
        .find(|g| {
            seen.iter().all(|s| after(d, project, s, g))
                && git::is_ancestor(&p.path, g, &p.base_ref())
                && !reds.iter().any(|r| r == g || after(d, project, g, r))
        })
}

/// A terminal fix task of the project for `test` (a title naming it or a list in its body).
fn terminal_fix(d: &Daemon, project: ProjectId, test: &str) -> Option<u64> {
    let w = d.world().ok()?;
    w.tasks
        .values()
        .filter(|t| t.project == project && t.state.is_terminal())
        .filter(|t| crate::basecheck::names_test(t, test))
        .map(|t| t.id.0)
        .max()
}

/// The known-fixed check both filers call: a red of every one of `tests` seen at `base` is
/// moot when each has a terminal fix task and is green at a commit after `base`, and none was
/// red again after that green. Returns the task that fixed the first one and the commit.
/// Logs a `fix_moot` intervention when it answers.
pub fn known_fixed(
    d: &Daemon,
    project: ProjectId,
    project_name: &str,
    base: &str,
    tests: &[String],
) -> Option<(u64, String)> {
    let mut first: Option<(u64, String)> = None;
    for t in tests {
        let task = terminal_fix(d, project, t)?;
        if regressed(d, project, base, t) {
            return None;
        }
        let sha = green_after(d, project, base, t)?;
        first.get_or_insert((task, sha));
    }
    let (task, sha) = first?;
    let why = format!(
        "{} red at {} is already fixed: task #{task} ended and the test is green at {sha}",
        tests.join(", "),
        crate::basecheck::short(base)
    );
    let _ = d.store.record_intervention(
        "fix_moot",
        Some(task),
        project_name,
        "mason",
        &why,
        &why,
        crate::daemon::now_ms(),
    );
    crate::basecheck::filer_note(
        d,
        &format!("fix-moot:{project_name}:{base}:{}", tests.join(",")),
        "info",
        &format!("Known-red filer: no fix task filed, {why}"),
    );
    Some((task, sha))
}

/// The base and the tests a fix task of the known-red filer names, from its body.
fn named(t: &Task) -> Option<(String, Vec<String>)> {
    if !(t.title.contains(" fails on ") || t.title.contains(" fail on ")) {
        return None;
    }
    let rest = t.body.split_once(" on `")?.1;
    let base = rest.split_once('`')?.0.to_string();
    let tests: Vec<String> = t
        .body
        .lines()
        .filter_map(|l| l.strip_prefix("- `")?.strip_suffix('`'))
        .map(String::from)
        .collect();
    (!base.is_empty() && !tests.is_empty()).then_some((base, tests))
}

/// The line a fix task is given when develop has deleted its exit script.
pub fn deleted_line(script: &str, sha: &str) -> String {
    format!("`{script}` was deleted on develop at {sha}.")
}

/// The file of the exit script `test` names (`s12`, `s12-real`). A cargo test's name does not
/// say where it lives, so it has none.
fn script_path(test: &str) -> Option<String> {
    let rest = test.strip_prefix('s')?;
    let (number, suffix) = rest.split_once('-').unwrap_or((rest, ""));
    let named = !number.is_empty()
        && number.bytes().all(|c| c.is_ascii_digit())
        && suffix.bytes().all(|c| c.is_ascii_lowercase());
    named.then(|| format!("scripts/exit/{test}.sh"))
}

/// The commit on the base that deleted the script `path`, when the file is there at `base` and
/// not at `tip`. A git read that fails answers `None`.
fn deleted_at(repo: &Path, base: &str, tip: &str, path: &str) -> Option<String> {
    let at = |rev: &str| git::run(repo, &["ls-tree", "--name-only", rev, "--", path]).ok();
    if at(base)?.trim().is_empty() || !at(tip)?.trim().is_empty() {
        return None;
    }
    let log = git::run(
        repo,
        &[
            "log",
            "-1",
            "--first-parent",
            "--diff-merges=first-parent",
            "--diff-filter=D",
            // `--diff-merges` alone would print the patch after the hash.
            "--no-patch",
            "--format=%H",
            &format!("{base}..{tip}"),
            "--",
            path,
        ],
    )
    .ok()?;
    Some(log.trim().to_string()).filter(|c| !c.is_empty())
}

/// Does `branch` change nothing since it left `tip` but the deleted `scripts` and notes it adds?
/// `None` when git cannot tell.
fn only_leftovers(repo: &Path, tip: &str, branch: &str, scripts: &[String]) -> Option<bool> {
    let range = format!("{tip}...{branch}");
    let diff = git::run(repo, &["diff", "--no-renames", "--name-status", &range]).ok()?;
    Some(diff.lines().all(|l| {
        l.split_once('\t').is_some_and(|(status, file)| {
            let note = status == "A"
                && (file.starts_with("docs/stages/") || file.starts_with("docs/decisions/"));
            note || scripts.iter().any(|s| s == file)
        })
    }))
}

fn before_develop(s: State) -> bool {
    matches!(s, State::Proposed | State::Queued | State::Exploring)
}

fn started(s: State) -> bool {
    matches!(
        s,
        State::Developing | State::Testing | State::Review | State::Landing
    )
}

/// Why nothing is left for a fix task to do.
struct Settled {
    /// The lines the task is given, each naming a commit.
    lines: Vec<String>,
    why: String,
    /// The files of the deleted scripts, when every named test is one: a started task with
    /// nothing else on its branch can be cancelled.
    all_deleted: Option<Vec<String>>,
    /// The commit that shows it: green there, or the script gone.
    at: String,
}

/// Is every one of `tests`, red at `base`, green later or deleted since?
fn settled(d: &Daemon, project: ProjectId, base: &str, tests: &[String]) -> Option<Settled> {
    let p = d.project(project)?;
    let mut green = None;
    let (mut lines, mut reasons, mut scripts) = (vec![], vec![], vec![]);
    let mut tip = None;
    let mut deleted = None;
    for test in tests {
        if let Some(g) = green_after(d, project, base, test) {
            if !regressed(d, project, base, test) {
                green.get_or_insert(g);
                continue;
            }
        }
        let path = script_path(test)?;
        if tip.is_none() {
            tip = git::rev_parse(&p.path, &p.base_ref()).ok();
        }
        let sha = deleted_at(&p.path, base, tip.as_deref()?.trim(), &path)?;
        lines.push(deleted_line(test, &sha));
        reasons.push(format!("`{test}` deleted on develop at {sha}"));
        deleted = Some(sha);
        scripts.push(path);
    }
    let all_deleted = (green.is_none() && !scripts.is_empty()).then_some(scripts);
    let at = green.clone().or(deleted).unwrap_or_default();
    if let Some(g) = green {
        lines.push(moot_line(&g));
        reasons.push(format!("fixed on develop at {g} (test green there)"));
    }
    (!lines.is_empty()).then(|| Settled {
        lines,
        why: reasons.join(", "),
        all_deleted,
        at,
    })
}

/// Close what develop has made moot: one pass over the open fix tasks.
/// Returns the tasks it cancelled or noted.
pub fn sweep(d: &Arc<Daemon>) -> Vec<u64> {
    let open: Vec<Task> = match d.world() {
        Ok(w) => w
            .tasks
            .values()
            .filter(|t| !t.state.is_terminal() && (before_develop(t.state) || started(t.state)))
            .cloned()
            .collect(),
        Err(_) => return vec![],
    };
    let mut done = vec![];
    for t in open {
        let Some((base, tests)) = named(&t) else {
            continue;
        };
        let Some(p) = d.project(t.project) else {
            continue;
        };
        let Some(found) = settled(d, t.project, &base, &tests) else {
            continue;
        };
        let cancel = if before_develop(t.state) {
            true
        } else if let Some(scripts) = &found.all_deleted {
            let tip = p.base_ref();
            let branch = format!("refs/heads/{}", p.branch(t.id.0));
            match only_leftovers(&p.path, &tip, &branch, scripts) {
                Some(only) => only,
                None => continue,
            }
        } else {
            false
        };
        let new: Vec<&str> = found
            .lines
            .iter()
            .filter(|l| !t.body.contains(l.as_str()))
            .map(String::as_str)
            .collect();
        // A task already told is left alone, unless it can now be cancelled.
        if new.is_empty() && !cancel {
            continue;
        }
        let line = new.join("\n");
        // A cancelled task is told too when a script went: nothing else in it names the commit.
        let note =
            !new.is_empty() && (!cancel || found.lines.iter().any(|l| l.contains("deleted")));
        if note {
            let _ = d.emit(EventKind::TrackerEdited {
                task: t.id,
                title: t.title.clone(),
                body: format!("{}\n\n{line}", t.body.trim_end()),
                priority: t.priority,
            });
        }
        if cancel {
            if d.emit(EventKind::Canceled {
                task: t.id,
                delete_branch: false,
            })
            .is_err()
            {
                continue;
            }
            crate::incident::closed_by(d, t.project, t.id.0, &found.at);
        } else {
            crate::repeatred::deliver(
                &d.task_dir(t.id),
                &format!(
                    "{line} If nothing is left to fix, call `request_exploration` or close with \
                     no change."
                ),
            );
        }
        let _ = d.store.record_intervention(
            "fix_moot",
            Some(t.id.0),
            &p.id,
            "mason",
            &found.why,
            &found.why,
            crate::daemon::now_ms(),
        );
        done.push(t.id.0);
    }
    done
}
