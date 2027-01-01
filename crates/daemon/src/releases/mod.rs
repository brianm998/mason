// SPDX-License-Identifier: GPL-3.0-or-later

//! Read-only views of the release records (the releases series, docs/releases.md). The
//! records themselves live in the event log and fold into `World::releases`; this module
//! turns them into the JSON the `/releases` routes return.

pub mod accounting;
pub mod alerts;
pub mod ci_read;
pub mod commands;
pub mod downloads;
pub mod drafts;
pub mod fix;
pub mod githost;
pub mod local_job;
pub mod local_run;
pub mod lost;
pub mod notes;
pub mod plans;
pub mod runner;
pub mod version;
pub mod view;
pub mod visibility;

use mason_core::*;
use mason_engine::World;
use serde_json::{json, Value};

/// Why a lookup found nothing.
#[derive(Debug, PartialEq, Eq)]
pub enum Missing {
    Project(String),
    Train(String),
    Build(String),
}

impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Missing::Project(p) => write!(f, "no project {p:?}"),
            Missing::Train(t) => write!(f, "no train {t:?}"),
            Missing::Build(b) => write!(f, "no build {b}"),
        }
    }
}

/// The JSON of one build record.
pub fn record_json(w: &World, r: &BuildRecord) -> Value {
    let project = w.projects.get(&r.project).map_or("", |p| p.name.as_str());
    let steps: Vec<Value> = r
        .steps
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "state": s.state.name(),
                "started_at": s.started_at.0,
                "ended_at": s.ended_at.map(|t| t.0),
                "duration_ms": s.ended_at.map(|e| e.0.saturating_sub(s.started_at.0)),
                "reason": runner::step_reason(r, s),
            })
        })
        .collect();
    json!({
        "id": r.id.0,
        "project": project,
        "project_id": r.project.0,
        "train": r.train,
        "build": r.build,
        "version": r.version,
        "tag": r.tag,
        "base_sha": r.base_sha,
        "trigger": r.trigger,
        "previous_build": r.previous_build,
        "last_public": r.last_public,
        "landed": r.landed,
        "incoming": r.incoming,
        "log_path": r.log_path,
        "ci_override": r.ci_override,
        "created_at": r.created_at.0,
        "steps": steps,
        "runs": r.runs.iter().map(|x| json!({
            "step": x.step, "provider": x.provider, "run_id": x.run_id, "url": x.url,
        })).collect::<Vec<_>>(),
        "artifacts": r.artifacts.iter().map(|x| json!({
            "name": x.name, "location": x.location, "size": x.size, "sha256": x.sha256,
        })).collect::<Vec<_>>(),
        "notes": r.notes,
        "notes_edited": r.notes_edited,
        "notes_lines": r.notes_lines.iter().map(|l| json!({
            "section": l.section, "text": l.text, "ids": l.ids,
        })).collect::<Vec<_>>(),
        "since_build": r.since_build,
        "notes_source": r.notes_source,
        "notes_baseline": r.notes_baseline,
        "stale_for": r.stale_for,
        "outcome": r.outcome.map(|o| o.name()),
        "errors": r.errors,
        "cancel_reason": r.cancel_reason,
        "visibility": r.visibility.name(),
        "observed": r.observed,
    })
}

fn project_of(w: &World, name: &str) -> Result<ProjectId, Missing> {
    w.projects
        .values()
        .find(|p| p.name == name)
        .map(|p| p.id)
        .ok_or_else(|| Missing::Project(name.to_string()))
}

/// The records of `project` (a name) and `train`, oldest first. An unknown project, or a
/// train that has no build, is `Missing`.
pub fn select<'a>(
    w: &'a World,
    project: Option<&str>,
    train: Option<&str>,
) -> Result<Vec<&'a BuildRecord>, Missing> {
    let pid = project.map(|p| project_of(w, p)).transpose()?;
    let of_project: Vec<&BuildRecord> = w
        .releases
        .values()
        .filter(|r| pid.is_none_or(|p| p == r.project))
        .collect();
    if let Some(t) = train {
        if !of_project.iter().any(|r| r.train == t) {
            return Err(Missing::Train(t.to_string()));
        }
    }
    Ok(of_project
        .into_iter()
        .filter(|r| train.is_none_or(|t| t == r.train))
        .collect())
}

/// `GET /releases`.
pub fn list_json(w: &World, project: Option<&str>, train: Option<&str>) -> Result<Value, Missing> {
    let rows = select(w, project, train)?;
    Ok(json!({"releases": rows.iter().map(|r| record_json(w, r)).collect::<Vec<_>>()}))
}

/// `GET /releases/last`: the newest build of the train, or of the project when no train is
/// named.
pub fn last_json(w: &World, project: &str, train: Option<&str>) -> Result<Value, Missing> {
    let rows = select(w, Some(project), train)?;
    let newest = rows
        .iter()
        .max_by_key(|r| r.id)
        .ok_or_else(|| Missing::Build(format!("of project {project:?}")))?;
    Ok(record_json(w, newest))
}

/// `GET /releases/{id}`.
pub fn show_json(w: &World, id: u64) -> Result<Value, Missing> {
    w.releases
        .get(&ReleaseId(id))
        .map(|r| record_json(w, r))
        .ok_or_else(|| Missing::Build(format!("#{id}")))
}
