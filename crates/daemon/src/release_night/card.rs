// SPDX-License-Identifier: GPL-3.0-or-later

//! Tonight's card (task 4299): what `GET /releases/night`, the Releases view and
//! `mason release tonight` show. The tick keeps tonight's rows in the store's `meta` table, so
//! that building a view does no git or network work. Inside the window the rows are the night's
//! record; outside it they are a dry look at the coming night, taken at most every few minutes
//! and again as soon as the owner asks something of the night.

use super::record::{self, Night, Record, Train};
use super::requests::{self, window as window_of};
use super::{act, clock};
use crate::config::ReleaseWindowMode as Mode;
use crate::daemon::Daemon;
use mason_core::release_night::Request;
use mason_engine::World;
use mason_protocol as pb;
use serde_json::{json, Value};
use std::sync::Arc;

const KEY: &str = "release_night_card";
/// How old the plan for the coming night may get before it is looked at again.
const STALE_MS: u64 = 5 * 60_000;
const DAY_MS: u64 = 24 * 3_600_000;
const WATCH_NOTE: &str = "The scheduler only watches: nothing is really started.";

/// What the requests of a night look like, to tell that the kept rows are older than one.
fn asked(night: Option<&Night>) -> String {
    night.map_or_else(
        || "[[],[]]".into(),
        |n| json!([n.first, n.skip]).to_string(),
    )
}

fn kept(d: &Daemon) -> Value {
    d.store
        .meta(KEY)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Keep tonight's rows, from the tick. `inside`: the window is open, so the record holds what
/// the tick just decided. Outside, a dry look is taken when the kept one is old or out of date.
pub(super) fn keep(d: &Arc<Daemon>, w: &World, inside: bool, now: u64, tz_min: i32) {
    let at = window_of(d).night(now, tz_min);
    let record = record::load(d);
    let night = record.nights.iter().find(|n| n.day == at.day);
    if inside {
        if let Some(night) = night {
            put(d, night, true, now, tz_min);
        }
        return;
    }
    let old = kept(d);
    let fresh = old["day"].as_i64() == Some(at.day)
        && old["open"] == false
        && old["mode"] == d.cfg.release_window.mode.name()
        && old["asked"] == asked(night)
        && old["at_ms"]
            .as_u64()
            .is_some_and(|t| now >= t && now - t < STALE_MS);
    if !fresh {
        dry(d, w, record, now, tz_min);
    }
}

/// Look again at once: the owner asked something of the night.
pub(super) fn refresh(d: &Arc<Daemon>, now: u64, tz_min: i32) {
    if let Ok(w) = d.world() {
        dry(d, &w, record::load(d), now, tz_min);
    }
}

/// Plan the night on a copy of the record and keep the rows; nothing starts.
fn dry(d: &Arc<Daemon>, w: &World, mut record: Record, now: u64, tz_min: i32) {
    let window = window_of(d);
    let at = window.night(now, tz_min);
    // The dry look works on the newest night, so drop any that is later than this one.
    record.nights.retain(|n| n.day <= at.day);
    act(d, w, &mut record, window, now, tz_min, None, true);
    if let Some(night) = record.nights.iter().find(|n| n.day == at.day) {
        put(d, night, at.contains(now), now, tz_min);
    }
}

fn start_words(t: &Train, tz_min: i32) -> String {
    match (t.expected_ms, t.latest_ms) {
        (Some(at), _) if t.state == "starting" => format!("at {}", clock(at, tz_min)),
        (Some(at), Some(latest)) if at < latest => {
            format!("{}, by {}", clock(at, tz_min), clock(latest, tz_min))
        }
        (_, Some(latest)) => format!("by {}", clock(latest, tz_min)),
        (Some(at), None) => format!("at {}", clock(at, tz_min)),
        (None, None) => String::new(),
    }
}

/// The state, reason and start of one train of a night.
fn standing(t: &Train, open: bool, tz_min: i32) -> (String, String, String) {
    if let Some(n) = t.build {
        let state = t.outcome.clone().unwrap_or_else(|| "running".into());
        let started = t.started_at.map_or_else(String::new, |at| {
            format!(", started at {}", clock(at, tz_min))
        });
        return (state, format!("Build {n}{started}."), String::new());
    }
    if let Some(at) = t.would_at {
        let at = clock(at, tz_min);
        let why = format!("It would have started at {at}.");
        return ("would start".into(), why, String::new());
    }
    // Before the window opens nothing is starting: it is the plan.
    let state = match t.state.as_str() {
        "starting" if !open => "planned",
        "" => "waiting",
        s => s,
    };
    (state.into(), t.why.clone(), start_words(t, tz_min))
}

/// Trains that cannot be judged go last; the others keep the night's order.
fn ordered(night: &Night) -> Vec<(&str, &Train)> {
    let mut list: Vec<(&str, &Train)> = night
        .order
        .iter()
        .filter_map(|k| Some((k.as_str(), night.trains.get(k)?)))
        .collect();
    list.sort_by_key(|(_, t)| t.state == "unknown" && t.build.is_none());
    list
}

fn put(d: &Daemon, night: &Night, open: bool, now: u64, tz_min: i32) {
    let rows: Vec<Value> = ordered(night)
        .into_iter()
        .filter_map(|(k, t)| {
            let (project, train) = k.split_once('/')?;
            let (state, reason, start) = standing(t, open, tz_min);
            let request = match requests::of(night, project) {
                Request::First(_) => "first",
                Request::Skip => "skip",
                Request::None => "",
            };
            Some(json!({
                "project": project, "train": train, "tickets": t.tickets,
                "ready_ms": t.ready_ms, "state": state, "reason": reason,
                "start": start, "request": request,
            }))
        })
        .collect();
    let mode = d.cfg.release_window.mode.name();
    let new = json!({
        "day": night.day, "open": open, "mode": mode, "asked": asked(Some(night)),
        "at_ms": now, "rows": rows,
    });
    let changed = {
        let old = kept(d);
        ["day", "open", "mode", "rows"]
            .iter()
            .any(|k| old[*k] != new[*k])
    };
    let text = new.to_string();
    match d.store.edit_meta(KEY, move |_| Some(text)) {
        Ok(()) if changed => d.poke(),
        Ok(()) => {}
        Err(e) => tracing::warn!("cannot keep tonight's card: {e}"),
    }
}

/// One line for each train of a night that has ended.
fn outcome(key: &str, t: &Train, tz_min: i32) -> String {
    match (t.build, t.would_at) {
        (Some(n), _) => format!(
            "{key}: build {n} {}",
            t.outcome.as_deref().unwrap_or("running")
        ),
        (None, Some(at)) => format!("{key}: would have started at {}", clock(at, tz_min)),
        (None, None) => format!("{key}: not built. {}", t.why),
    }
}

fn last_night(record: &Record, now: u64, tz_min: i32) -> Vec<String> {
    let ended = record.nights.iter().rev().find(|n| n.end_ms <= now);
    ended.map_or_else(Vec::new, |n| {
        ordered(n)
            .into_iter()
            .map(|(k, t)| outcome(k, t, tz_min))
            .collect()
    })
}

/// The night as it stands at `now`; `None` while the scheduler is off. Reads the store only.
pub fn view(d: &Daemon, now: u64, tz_min: i32) -> Option<pb::ReleaseNight> {
    let cfg = &d.cfg.release_window;
    if cfg.mode == Mode::Off {
        return None;
    }
    let at = window_of(d).night(now, tz_min);
    let open = at.contains(now);
    let hm = |m: u32| format!("{:02}:{:02}", m / 60, m % 60);
    let (opens, closes) = (hm(cfg.start_min), hm(cfg.end_min));
    let heading = if open {
        format!("Tonight: the window is open until {closes}")
    } else {
        format!("Plan for the coming night: the window opens at {opens}")
    };
    let card = kept(d);
    let found = card["rows"]
        .as_array()
        .filter(|_| card["day"].as_i64() == Some(at.day));
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let mut rows: Vec<pb::ReleaseNightRow> = found
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, r)| pb::ReleaseNightRow {
            position: i as u32 + 1,
            project: text(&r["project"]),
            train: text(&r["train"]),
            name: text(&r["project"]),
            tickets: r["tickets"].as_u64().unwrap_or(0),
            days_since_ready: r["ready_ms"]
                .as_u64()
                .map(|t| (now.saturating_sub(t) / DAY_MS) as u32),
            state: text(&r["state"]),
            reason: text(&r["reason"]),
            start: text(&r["start"]),
            request: text(&r["request"]),
            controls: false,
        })
        .collect();
    let projects: Vec<String> = rows.iter().map(|r| r.project.clone()).collect();
    for (i, row) in rows.iter_mut().enumerate() {
        row.controls = !projects[..i].contains(&row.project);
        if projects.iter().filter(|p| **p == row.project).count() > 1 {
            row.name = format!("{}/{}", row.project, row.train);
        }
    }
    let note = if cfg.mode == Mode::Watch {
        WATCH_NOTE.into()
    } else {
        String::new()
    };
    Some(pb::ReleaseNight {
        mode: cfg.mode.name().into(),
        opens,
        closes,
        open,
        heading,
        note,
        rows,
        last_night: last_night(&record::load(d), now, tz_min),
    })
}
