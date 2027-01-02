// SPDX-License-Identifier: GPL-3.0-or-later

//! Which landed change each fix task repairs (#5055, decision 4805). Only records and reads:
//! nothing here changes what is filed or how.

use crate::daemon::{now_ms, Daemon};
use mason_core::{ProjectId, State, TaskId};
use mason_landing::git;
use mason_store::FixCauseRow;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// How a cause was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    FirstBad,
    Bisect,
    Diagnosis,
}

impl How {
    pub fn name(self) -> &'static str {
        match self {
            How::FirstBad => "first_bad",
            How::Bisect => "bisect",
            How::Diagnosis => "diagnosis",
        }
    }
}

fn add(d: &Daemon, project: &str, fix: u64, kind: &str, id: u64, how: How) {
    let row = FixCauseRow {
        fix_task: fix,
        project: project.into(),
        cause_kind: kind.into(),
        cause_id: id.to_string(),
        how: how.name().into(),
        at_ms: now_ms(),
    };
    if let Err(e) = d.store.add_fix_cause(&row) {
        tracing::warn!(fix, "the cause of the fix was not recorded: {e}");
    }
}

/// `fix` repairs the landing `batch`: record the batch and each task it landed.
pub(crate) fn of_batch(d: &Daemon, pid: ProjectId, fix: u64, batch: u64, how: How) {
    let Some(p) = d.project(pid) else { return };
    let Some(row) = d
        .store
        .batches(Some(&p.id), 500)
        .ok()
        .and_then(|rows| rows.into_iter().find(|b| b.id == batch))
    else {
        return;
    };
    add(d, &p.id, fix, "batch", batch, how);
    for task in row.landed.split(',').filter_map(|t| t.trim().parse().ok()) {
        if task != fix {
            add(d, &p.id, fix, "task", task, how);
        }
    }
}

/// `fix` repairs whatever landing brought `commit` to the base; nothing when no landing did.
pub(crate) fn of_commit(d: &Daemon, pid: ProjectId, fix: u64, commit: &str, how: How) {
    if commit.len() < 7 || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return;
    }
    let Some(p) = d.project(pid) else { return };
    let Ok(full) = git::rev_parse(&p.path, &format!("{commit}^{{commit}}")) else {
        return;
    };
    if let Some((batch, _)) = crate::landing::landing_at(d, p, full.trim()) {
        of_batch(d, pid, fix, batch, how);
    }
}

/// The task numbers `text` names as `#N`; `batch #N` is a batch, not a task.
fn named_tasks(text: &str) -> BTreeSet<u64> {
    text.match_indices('#')
        .filter(|(at, _)| {
            !text[..*at]
                .trim_end()
                .to_ascii_lowercase()
                .ends_with("batch")
        })
        .filter_map(|(at, _)| {
            let rest = &text[at + 1..];
            let end = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            rest[..end].parse().ok()
        })
        .collect()
}

/// The diagnosis of `task` filed `fix`. When it blames the code (`code_defect`, `missing_test`)
/// and names landed tasks, in its summary or in the ticket (`said`), those are causes.
pub(crate) fn diagnosed(d: &Daemon, diagnosis: Option<u64>, task: u64, fix: u64, said: &str) {
    let rows = d.store.diagnoses(None).unwrap_or_default();
    let row = match diagnosis {
        Some(id) => rows.into_iter().find(|r| r.id == id),
        None => rows
            .into_iter()
            .filter(|r| r.task == task)
            .max_by_key(|r| r.id),
    };
    let Some(a) = row.and_then(|r| serde_json::from_str::<Value>(&r.args).ok()) else {
        return;
    };
    if !matches!(a["cause"].as_str(), Some("code_defect" | "missing_test")) {
        return;
    }
    let text = format!("{}\n{said}", a["summary"].as_str().unwrap_or(""));
    let Ok(w) = d.world() else { return };
    for n in named_tasks(&text) {
        if n == task || n == fix {
            continue;
        }
        let Some(t) = w.tasks.get(&TaskId(n)).filter(|t| t.state == State::Landed) else {
            continue;
        };
        if let Some(p) = d.project(t.project) {
            add(d, &p.id, fix, "task", n, How::Diagnosis);
        }
    }
}

/// `caused_by` of a fix task and `later_fixed_by` of a causing task, for the task's page.
pub(crate) fn of_task(d: &Daemon, task: u64) -> (Value, Value) {
    let line = |r: &FixCauseRow| json!({"kind": r.cause_kind, "id": r.cause_id, "how": r.how});
    let caused_by: Vec<Value> = d
        .store
        .causes_of_fix(task)
        .unwrap_or_default()
        .iter()
        .map(line)
        .collect();
    let later: Vec<Value> = d
        .store
        .fixes_of_cause("task", &task.to_string())
        .unwrap_or_default()
        .iter()
        .map(|r| json!({"task": r.fix_task, "how": r.how}))
        .collect();
    (Value::Array(caused_by), Value::Array(later))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_number_is_not_a_task_number() {
        let found = named_tasks("#12 broke it, after batch #7; see Batch  #8 and (#13).");
        assert_eq!(found, BTreeSet::from([12, 13]));
    }
}
