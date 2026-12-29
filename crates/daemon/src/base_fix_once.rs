// SPDX-License-Identifier: GPL-3.0-or-later

//! One base-fix task per red signature (task 3117). A red base is told apart by its check and
//! its first error. A second batch that meets the same red adds its evidence to the open fix
//! task instead of filing another. A fix task's own test step runs the red check and what its
//! change affects: a change that touches only docs runs no cargo tests.

use crate::daemon::Daemon;
use mason_core::{EventKind, ProjectId};
use std::sync::Arc;

fn short(tip: &str) -> &str {
    tip.get(..10).unwrap_or(tip)
}

/// The check a red base names: the first failed suite, or `landing` when none is named.
pub fn check_name(failed: &std::collections::BTreeSet<String>) -> String {
    failed
        .iter()
        .next()
        .cloned()
        .unwrap_or_else(|| "landing".to_string())
}

/// Whether a line is not an error to name: a libtest summary (`test result: ok. 4 passed; 0
/// failed`), a zero count, or a line of a diff or of source code shown in a diff.
fn is_noise(l: &str) -> bool {
    let low = l.to_lowercase();
    low.starts_with("test result:")
        || low.starts_with("diff in ")
        || l.starts_with(['+', '-'])
        || l.starts_with("@@")
        || has_zero_count(&low)
        || (low.starts_with("assert") && low.contains("!("))
}

/// Whether `low` has a count of zero before `failed` or `errors` (`0 failed`).
fn has_zero_count(low: &str) -> bool {
    ["failed", "errors", "error"].iter().any(|w| {
        low.match_indices(&format!("0 {w}"))
            .any(|(i, _)| !low[..i].ends_with(|c: char| c.is_ascii_digit() || c == '.'))
    })
}

/// The first error of a red base: the first note line that reads as an error (an `error`, a
/// panic, a failed assert or a `has no` rule), else the first line at all. Libtest summaries
/// and diff lines are never the error.
pub fn first_error(notes: &[String]) -> String {
    let lines: Vec<&str> = notes
        .iter()
        .flat_map(|n| n.lines())
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let key = |l: &&&str| {
        let low = l.to_lowercase();
        !is_noise(l)
            && [
                "error", "panicked", "assert", "has no ", "failed", "missing",
            ]
            .iter()
            .any(|k| low.contains(k))
    };
    lines
        .iter()
        .find(key)
        .or_else(|| lines.iter().find(|l| !is_noise(l)))
        .or_else(|| lines.first())
        .map(|l| l.to_string())
        .unwrap_or_default()
}

/// The open fix task that already lists one of `tests` (the ledger's grouped task or one
/// filed for the test), with this red's evidence added. Names that are no test are skipped.
pub fn join_existing_fix(
    d: &Arc<Daemon>,
    pid: ProjectId,
    project: &str,
    tests: &[String],
    tip: &str,
    batch_id: u64,
    why: &str,
) -> Option<u64> {
    let n = tests
        .iter()
        .filter(|t| mason_testing::gates::is_test_name(t))
        .find_map(
            |t| match crate::basecheck::existing_fix_in(d, pid, project, t) {
                Some(crate::basecheck::Fix::Task(n)) => Some(n),
                _ => None,
            },
        )?;
    let mut red = crate::incident::Red::new(pid, "", tip);
    red.names = tests.to_vec();
    red.evidence = evidence(batch_id, tip, why);
    crate::incident::attach(d, n, &red);
    Some(n)
}

/// The open task of `tasks` filed for this red signature (check plus first error).
pub fn open_for(
    tasks: &[(u64, String, mason_core::State)],
    check: &str,
    error: &str,
) -> Option<u64> {
    tasks
        .iter()
        .filter(|(_, t, s)| {
            !s.is_terminal() && mason_testing::basered::is_title_for(t, check, error)
        })
        .map(|(id, ..)| *id)
        .min()
}

/// What a batch that met the red adds to the fix task.
pub fn evidence(batch_id: u64, tip: &str, why: &str) -> String {
    format!(
        "Also met by batch #{batch_id} at {}: {}",
        short(tip),
        why.lines().next().unwrap_or("")
    )
}

/// Add `line` to the open task `task`'s body, once.
pub fn add_evidence(d: &Arc<Daemon>, task: u64, line: &str) {
    let Ok(w) = d.world() else { return };
    let Some(t) = w.tasks.get(&mason_core::TaskId(task)) else {
        return;
    };
    if t.state.is_terminal() || t.body.contains(line) {
        return;
    }
    let _ = d.emit(EventKind::TrackerEdited {
        task: t.id,
        title: t.title.clone(),
        body: format!("{}\n\n{line}", t.body.trim_end()),
        priority: t.priority,
    });
}

/// File the fix task for a red signature, or add this batch's evidence to the open one. Returns
/// the task either way.
#[allow(clippy::too_many_arguments)]
pub fn file_or_join(
    d: &Arc<Daemon>,
    pid: ProjectId,
    check: &str,
    error: &str,
    tip: &str,
    batch_id: u64,
    why: &str,
    body: &str,
) -> Option<u64> {
    file_or_join_named(d, pid, check, &[], error, tip, batch_id, why, body)
}

/// [`file_or_join`] with the failing names, when the run gave them.
#[allow(clippy::too_many_arguments)]
pub fn file_or_join_named(
    d: &Arc<Daemon>,
    pid: ProjectId,
    check: &str,
    names: &[String],
    error: &str,
    tip: &str,
    batch_id: u64,
    why: &str,
    body: &str,
) -> Option<u64> {
    let mut red = crate::incident::Red::new(pid, check, tip);
    red.names = names.to_vec();
    red.error = error;
    red.output = body;
    red.evidence = evidence(batch_id, tip, why);
    // The open task of this check and first error (task 3117).
    let known = || {
        let open: Vec<(u64, String, mason_core::State)> = d
            .world()
            .map(|w| {
                w.tasks
                    .values()
                    .filter(|t| t.project == pid)
                    .map(|t| (t.id.0, t.title.clone(), t.state))
                    .collect()
            })
            .unwrap_or_default();
        open_for(&open, check, error)
    };
    crate::incident::report(d, &red, known, || {
        // The red-fix marker names the check and the base, so the red lane knows the task.
        let sig = crate::redfix::signature(check, tip);
        Some(crate::incident::Filing::urgent(
            mason_testing::basered::title(check, short(tip), error),
            format!(
                "{}\n\n{}\n",
                body.trim_end(),
                crate::redfix::mark_line(&sig)
            ),
        ))
    })
}

/// Whether a task title is a base-fix task's: filed for a red base or a red CI job.
pub fn is_fix_title(title: &str) -> bool {
    title.starts_with("Fix the base") || title.contains(" is red on ") || title.contains(" red on ")
}

/// Whether a path is docs or notes, which no cargo test reads.
fn is_doc(p: &str) -> bool {
    p.starts_with("docs/") || p.ends_with(".md")
}

/// A base-fix task whose change touches only docs: its cargo suites have nothing to prove, and
/// only the red check (lint) runs. Never true for an empty change.
pub fn docs_only_fix(title: &str, paths: &[String]) -> bool {
    is_fix_title(title) && !paths.is_empty() && paths.iter().all(|p| is_doc(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn first_error_skips_a_libtest_summary_with_zero_failed() {
        let notes = n(&[
            "cargo-workspace: test result: ok. 4 passed; 0 failed; 0 ignored",
            "thread 'x' panicked at a.rs:1:1:",
        ]);
        assert_eq!(first_error(&notes), "thread 'x' panicked at a.rs:1:1:");
        // With nothing else, the summary is still not preferred over a plain line.
        let only = n(&["test result: ok. 4 passed; 0 failed", "see the log"]);
        assert_eq!(first_error(&only), "see the log");
        // A real count of failures is a failure, but not by the summary line.
        assert!(has_zero_count("0 failed"));
        assert!(!has_zero_count("10 failed"));
    }

    #[test]
    fn first_error_skips_rustfmt_diff_lines() {
        let notes = n(&[
            "lint: Diff in /w/crates/a/src/x.rs:12:",
            "-    assert_ne!(code, 0);",
            "+    assert_ne!(code, 0, \"{out}\");",
            "     assert_ne!(code, 0, \"{out}\");",
            "error: process exited with 1",
        ]);
        assert_eq!(first_error(&notes), "error: process exited with 1");
    }
}
