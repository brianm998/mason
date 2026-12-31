// SPDX-License-Identifier: GPL-3.0-or-later

//! What the owner asks of the nightly scheduler for one night (task 4292, decision 4200): build
//! these projects first, or not at all. A request belongs to the running night inside the window
//! and to the next one outside it, is kept in that night's record and ends with it.

use super::record::{self, Night};
use super::{last_ready, scheduled, tickets_since};
use crate::config::{ProjectCfg, ReleaseWindowMode as Mode};
use crate::daemon::Daemon;
use crate::releases::commands::{Out, Refusal};
use mason_core::release_night::{Request, Window};
use mason_core::ProjectId;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    First,
    Skip,
    Clear,
}

pub(super) fn window(d: &Daemon) -> Window {
    Window {
        start_min: d.cfg.release_window.start_min,
        end_min: d.cfg.release_window.end_min,
    }
}

/// What the owner asked of a project for this night.
pub(super) fn of(night: &Night, project: &str) -> Request {
    if night.skip.contains(project) {
        return Request::Skip;
    }
    match night.first.iter().position(|p| p == project) {
        Some(place) => Request::First(place as u32),
        None => Request::None,
    }
}

/// Is the scheduler on, the window open and the project skipped for it? Then nothing of the
/// project starts by itself.
pub(crate) fn skipped_now(d: &Daemon, project: &str, now: u64, tz_min: i32) -> bool {
    if d.cfg.release_window.mode != Mode::On {
        return false;
    }
    let at = window(d).night(now, tz_min);
    at.contains(now)
        && record::load(d)
            .nights
            .iter()
            .any(|n| n.day == at.day && n.skip.contains(project))
}

/// `{request, projects}`, as `POST /releases/night/request` takes it.
pub(crate) fn from_json(d: &Arc<Daemon>, body: &Value, now: u64, tz_min: i32) -> Out {
    let what = match body["request"].as_str() {
        Some("first") => Ask::First,
        Some("skip") => Ask::Skip,
        Some("clear") => Ask::Clear,
        _ => return Err(Refusal::new(400, "request is first, skip or clear")),
    };
    let projects: Vec<String> = serde_json::from_value(body["projects"].clone())
        .map_err(|_| Refusal::new(400, "projects must be a list of project names"))?;
    set(d, what, &projects, now, tz_min)
}

fn change(night: &mut Night, what: Ask, projects: &[String]) {
    night.first.retain(|p| !projects.contains(p));
    night.skip.retain(|p| !projects.contains(p));
    match what {
        // The newest request goes ahead of the earlier ones.
        Ask::First => {
            night.first.splice(0..0, projects.iter().cloned());
        }
        Ask::Skip => night.skip.extend(projects.iter().cloned()),
        Ask::Clear => {}
    }
}

/// What to say about a project whose request will not lead to a build as things stand.
fn idle(d: &Arc<Daemon>, pid: ProjectId, project: &ProjectCfg) -> Option<String> {
    let trains = scheduled(d, pid, project);
    let name = &project.id;
    if trains.is_empty() {
        return Some(format!(
            "{name} has no enabled release schedule with `at`, `after_run` or \
             `when_drained`, so the night does not build it."
        ));
    }
    let w = d.world().ok()?;
    let nothing = trains.iter().all(|(_, _, train)| {
        let since = last_ready(&w, pid, train).map(|r| r.base_sha.as_str());
        tickets_since(project, train, since, &project.base_ref()) == Ok(0)
    });
    nothing.then(|| {
        format!(
            "{name} has nothing to release: it will not build unless something lands on its base."
        )
    })
}

/// Record a request for the night `now` belongs to. All the projects are checked before any is
/// recorded.
pub fn set(d: &Arc<Daemon>, what: Ask, projects: &[String], now: u64, tz_min: i32) -> Out {
    let mode = d.cfg.release_window.mode;
    if mode == Mode::Off {
        return Err(Refusal::new(
            409,
            "The nightly release scheduler is off (`[release_window] mode` in daemon.toml), so \
             there is no night to ask anything of.",
        ));
    }
    let mut named: Vec<String> = vec![];
    let mut notes: Vec<String> = vec![];
    for name in projects {
        if named.contains(name) {
            continue;
        }
        let found = d
            .project_id_by_name(name)
            .and_then(|pid| Some((pid, d.project(pid)?)));
        let Some((pid, project)) = found else {
            return Err(Refusal::new(404, format!("no project {name:?}")));
        };
        let has_train =
            crate::releases::version::config_of(project).is_ok_and(|c| !c.trains.is_empty());
        if !has_train {
            return Err(Refusal::new(
                400,
                format!("{name} has no release train, so the night has nothing of it to order."),
            ));
        }
        if what != Ask::Clear {
            notes.extend(idle(d, pid, project));
        }
        named.push(name.clone());
    }
    if named.is_empty() {
        return Err(Refusal::new(400, "name at least one project"));
    }
    if mode == Mode::Watch {
        notes.push(
            "The scheduler only watches: this changes what it records, not what is built.".into(),
        );
    }
    let window = window(d);
    let at = window.night(now, tz_min);
    record::ask(d, at, move |night| change(night, what, &named))
        .map_err(|e| Refusal::new(500, e))?;
    // The card shows the new order with this answer, not at the next tick.
    super::card::refresh(d, now, tz_min);
    d.poke();
    let record = record::load(d);
    let night = record.nights.iter().find(|n| n.day == at.day);
    Ok(json!({
        "ok": true,
        "day": at.day,
        "start_ms": at.start_ms,
        "end_ms": at.end_ms,
        "opens": format!("{:02}:{:02}", window.start_min / 60, window.start_min % 60),
        "first": night.map(|n| n.first.clone()).unwrap_or_default(),
        "skip": night.map(|n| n.skip.clone()).unwrap_or_default(),
        "notes": notes,
    }))
}
