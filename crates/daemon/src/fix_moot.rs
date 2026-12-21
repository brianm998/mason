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
//! Both log a `fix_moot` intervention.

use crate::daemon::Daemon;
use mason_core::{EventKind, ProjectId, State, Task};
use mason_landing::git;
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

fn before_develop(s: State) -> bool {
    matches!(s, State::Proposed | State::Queued | State::Exploring)
}

fn started(s: State) -> bool {
    matches!(
        s,
        State::Developing | State::Testing | State::Review | State::Landing
    )
}

/// Close what the greens on develop have made moot: one pass over the open fix tasks.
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
        let project_name = d
            .project(t.project)
            .map(|p| p.id.clone())
            .unwrap_or_default();
        let mut sha = None;
        let mut all = true;
        for test in &tests {
            match green_after(d, t.project, &base, test) {
                Some(g) if !regressed(d, t.project, &base, test) => {
                    sha.get_or_insert(g);
                }
                _ => {
                    all = false;
                    break;
                }
            }
        }
        let (true, Some(sha)) = (all, sha) else {
            continue;
        };
        let line = moot_line(&sha);
        if t.body.contains(&line) {
            continue;
        }
        let why = format!("fixed on develop at {sha} (test green there)");
        if before_develop(t.state) {
            if d.emit(EventKind::Canceled {
                task: t.id,
                delete_branch: false,
            })
            .is_err()
            {
                continue;
            }
        } else {
            let _ = d.emit(EventKind::TrackerEdited {
                task: t.id,
                title: t.title.clone(),
                body: format!("{}\n\n{line}", t.body.trim_end()),
                priority: t.priority,
            });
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
            &project_name,
            "mason",
            &why,
            &why,
            crate::daemon::now_ms(),
        );
        done.push(t.id.0);
    }
    done
}
