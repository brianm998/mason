// SPDX-License-Identifier: GPL-3.0-or-later

//! The owner's actions on intake candidates (R2): `take` lets an open issue in, `dismiss`
//! hides it until the tracker shows a newer edit, `undismiss` reverses that. Each is recorded
//! in the store (`intake_decisions`) and in the event log (`IntakeDecided`), then one look at
//! the tracker follows at once, so the task (or the vanished candidate) shows without waiting
//! for the next poll. Taking an issue changes nothing about its trust: the import path stays
//! the one the poll uses.

use crate::config::{ImportAs, TrackerCfg};
use crate::daemon::{now_ms, Daemon};
use crate::tracker::{poll_once, Summary};
use mason_adapter_api::service::{Item, TrackerAdapter};
use mason_core::{EventKind, ProjectId};
use mason_store::IntakeDecisionRow;

/// What `take` did.
#[derive(Clone, Debug)]
pub struct Taken {
    /// The tracker's label went on the issue (otherwise the admission is recorded here).
    pub labelled: bool,
    /// Why labelling did not work, when it did not.
    pub label_error: Option<String>,
    /// What the look that followed found.
    pub sync: Result<Summary, String>,
}

fn record(
    d: &std::sync::Arc<Daemon>,
    pid: ProjectId,
    number: u64,
    decision: &str,
    who: &str,
    detail: &str,
) -> Result<(), String> {
    d.emit(EventKind::IntakeDecided {
        project: pid,
        number,
        decision: decision.into(),
        by: who.into(),
        detail: detail.into(),
    })
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn known(d: &Daemon, pid: ProjectId, project: &str, number: u64) -> Result<(), String> {
    let tracked = d
        .store
        .tracker_items(project)
        .map_err(|e| e.to_string())?
        .iter()
        .any(|r| r.number == number);
    if tracked {
        return Err(format!("issue #{number} is already a task of {project}"));
    }
    let listed = d.tracker.candidates(pid).iter().any(|c| c.number == number);
    let decided = d
        .store
        .intake_decision(project, number)
        .map_err(|e| e.to_string())?
        .is_some();
    if listed || decided {
        Ok(())
    } else {
        Err(format!(
            "issue #{number} is not an intake candidate of {project} (see `mason intake list --project {project}`)"
        ))
    }
}

/// Let issue `number` in: put the project's label on it (or, when the tracker cannot,
/// remember here that the owner took it), then look at the tracker once. `as_` overrides the
/// project's `import_as` for this issue only; `priority` is the issue's priority.
#[allow(clippy::too_many_arguments)]
pub fn take(
    d: &std::sync::Arc<Daemon>,
    pid: ProjectId,
    adapter: &dyn TrackerAdapter,
    cfg: &TrackerCfg,
    number: u64,
    as_: Option<ImportAs>,
    priority: Option<&str>,
    who: &str,
) -> Result<Taken, String> {
    let p = d.project(pid).ok_or("no such project")?;
    if let Some(pr) = priority {
        if !["urgent", "high", "normal", "low"].contains(&pr) {
            return Err(format!(
                "priority must be urgent, high, normal or low, not {pr:?}"
            ));
        }
    }
    known(d, pid, &p.id, number)?;
    let (labelled, label_error) = match adapter.add_label(number, &cfg.label) {
        Ok(()) => (true, None),
        Err(e) => (false, Some(e.detail)),
    };
    let decision = match as_ {
        None => "take",
        Some(ImportAs::Proposed) => "take-proposed",
        Some(ImportAs::Queued) => "take-queued",
    };
    let reason = match &label_error {
        None => format!("labelled `{}`", cfg.label),
        Some(e) => format!("owner took it here; the tracker would not label it: {e}"),
    };
    d.store
        .put_intake_decision(&IntakeDecisionRow {
            project: p.id.clone(),
            number,
            decision: decision.into(),
            by: who.into(),
            at_ms: now_ms(),
            reason: reason.clone(),
        })
        .map_err(|e| e.to_string())?;
    let mut detail = match as_ {
        None => String::new(),
        Some(ImportAs::Proposed) => "as=proposed".to_string(),
        Some(ImportAs::Queued) => "as=queued".to_string(),
    };
    if let Some(pr) = priority {
        d.tracker.set_owner_priority(pid, number, pr);
        detail = format!("{detail} priority={pr}").trim().to_string();
    }
    if !labelled {
        detail = format!("{detail} (recorded here, not labelled)")
            .trim()
            .to_string();
    }
    record(d, pid, number, "take", who, &detail)?;
    d.tracker.resync(pid);
    let sync = poll_once(d, pid, adapter, cfg);
    Ok(Taken {
        labelled,
        label_error,
        sync,
    })
}

/// Hide issue `number` until the tracker shows an edit newer than now. With `comment` the
/// reason is also posted on the issue, best effort (the dismissal stands if that fails).
#[allow(clippy::too_many_arguments)]
pub fn dismiss(
    d: &std::sync::Arc<Daemon>,
    pid: ProjectId,
    adapter: &dyn TrackerAdapter,
    cfg: &TrackerCfg,
    number: u64,
    reason: &str,
    comment: bool,
    who: &str,
) -> Result<Result<Summary, String>, String> {
    let p = d.project(pid).ok_or("no such project")?;
    known(d, pid, &p.id, number)?;
    // The comment comes first: it edits the issue, and the dismissal is dated after it.
    if comment {
        let note = if reason.is_empty() {
            "MASON will not take this issue.".to_string()
        } else {
            format!("MASON will not take this issue: {reason}")
        };
        let item = Item {
            number,
            open: true,
            ..Default::default()
        };
        if let Err(e) = adapter.mirror(&item, &note) {
            tracing::warn!(issue = number, "commenting the dismissal failed: {e}");
        }
    }
    d.store
        .put_intake_decision(&IntakeDecisionRow {
            project: p.id.clone(),
            number,
            decision: "dismiss".into(),
            by: who.into(),
            at_ms: now_ms(),
            reason: reason.into(),
        })
        .map_err(|e| e.to_string())?;
    record(d, pid, number, "dismiss", who, reason)?;
    d.tracker.resync(pid);
    Ok(poll_once(d, pid, adapter, cfg))
}

/// Bring a dismissed issue back as a candidate.
pub fn undismiss(
    d: &std::sync::Arc<Daemon>,
    pid: ProjectId,
    adapter: &dyn TrackerAdapter,
    cfg: &TrackerCfg,
    number: u64,
    who: &str,
) -> Result<Result<Summary, String>, String> {
    let p = d.project(pid).ok_or("no such project")?;
    match d
        .store
        .intake_decision(&p.id, number)
        .map_err(|e| e.to_string())?
    {
        Some(r) if r.decision == "dismiss" => {}
        _ => return Err(format!("issue #{number} is not dismissed in {}", p.id)),
    }
    d.store
        .delete_intake_decision(&p.id, number)
        .map_err(|e| e.to_string())?;
    record(d, pid, number, "undismiss", who, "")?;
    d.tracker.resync(pid);
    Ok(poll_once(d, pid, adapter, cfg))
}
