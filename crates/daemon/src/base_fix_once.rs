// SPDX-License-Identifier: GPL-3.0-or-later

//! One base-fix task per red signature (task 3117). A red base is told apart by its check and
//! its first error. A second batch that meets the same red adds its evidence to the open fix
//! task instead of filing another. A fix task's own test step runs the red check and what its
//! change affects: a change that touches only docs runs no cargo tests.

use crate::daemon::Daemon;
use mason_core::{Effect, EventKind, Priority, ProjectId, TrustSource};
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

/// The first error of a red base: the first note line that reads as an error (an `error`, a
/// panic, a failed assert or a `has no` rule), else the first line at all.
pub fn first_error(notes: &[String]) -> String {
    let lines: Vec<&str> = notes
        .iter()
        .flat_map(|n| n.lines())
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let key = |l: &&&str| {
        let low = l.to_lowercase();
        ["error", "panicked", "assert", "has no ", "failed", "missing"]
            .iter()
            .any(|k| low.contains(k))
    };
    lines
        .iter()
        .find(key)
        .or_else(|| lines.first())
        .map(|l| l.to_string())
        .unwrap_or_default()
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
/// the task either way. Serialised with the other base-red filers.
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
    let _g = crate::basecheck::FILING
        .lock()
        .unwrap_or_else(|e| e.into_inner());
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
    // The signature first: one red of a check at a base is one task, whatever its error says.
    let sig = crate::redfix::signature(check, tip);
    let by_sig = d.world().ok().and_then(|w| {
        crate::redfix::open_task(w.tasks.values(), pid, &sig).map(|t| t.id.0)
    });
    if let Some(t) = by_sig.or_else(|| open_for(&open, check, error)) {
        add_evidence(d, t, &evidence(batch_id, tip, why));
        return Some(t);
    }
    d.emit(EventKind::TaskFiled {
        project: pid,
        title: mason_testing::basered::title(check, short(tip), error),
        body: format!("{}\n\n{}\n", body.trim_end(), crate::redfix::mark_line(&sig)),
        priority: Priority::Urgent,
        trust: TrustSource::Owner,
        explored: false,
        proposed: false,
        blockers: vec![],
        not_before: None,
    })
    .ok()
    .and_then(|a| {
        a.effects.iter().find_map(|e| match e {
            Effect::TaskCreated { task } => Some(task.0),
            _ => None,
        })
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
