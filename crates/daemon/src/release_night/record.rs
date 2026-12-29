// SPDX-License-Identifier: GPL-3.0-or-later

//! The record of this night and the one before (task 4291), kept as JSON in the store's `meta`
//! table so that a restart neither repeats nor forgets a night.

use crate::daemon::Daemon;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const KEY: &str = "release_night";
/// Changes of reason kept for one train in one night.
const WAITS_KEPT: usize = 30;

/// What the night did with one train.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Train {
    /// Tickets landed since the last ready build, when it was last looked at.
    pub tickets: u64,
    /// `watch`: when it would have started, and until when it would have run.
    pub would_at: Option<u64>,
    pub would_until: Option<u64>,
    /// `on`: when it was started.
    pub started_at: Option<u64>,
    /// The train's newest build number before the start.
    pub before_build: u64,
    pub build: Option<u64>,
    pub outcome: Option<String>,
    /// Refused: it is not tried again before this.
    pub not_before_ms: Option<u64>,
    /// Why it stands where it does.
    pub why: String,
    /// Each change of reason, with when.
    pub waits: Vec<(u64, String)>,
}

impl Train {
    pub(super) fn say(&mut self, now: u64, why: &str) {
        self.why = why.to_string();
        if self.waits.last().is_none_or(|(_, w)| w != why) {
            self.waits.push((now, why.to_string()));
            if self.waits.len() > WAITS_KEPT {
                self.waits.remove(0);
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Night {
    /// The local day on which the window opened.
    pub day: i64,
    pub start_ms: u64,
    pub end_ms: u64,
    /// `project/train`, in the order the trains go.
    pub order: Vec<String>,
    /// By `project/train`.
    pub trains: BTreeMap<String, Train>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    /// Oldest first; at most this night and the one before.
    pub nights: Vec<Night>,
}

fn train_json(t: &Train) -> Value {
    json!({
        "tickets": t.tickets, "would_at": t.would_at, "would_until": t.would_until,
        "started_at": t.started_at, "before_build": t.before_build, "build": t.build,
        "outcome": t.outcome, "not_before_ms": t.not_before_ms, "why": t.why, "waits": t.waits,
    })
}

fn train_of(v: &Value) -> Train {
    let text = |v: &Value| v.as_str().map(String::from);
    Train {
        tickets: v["tickets"].as_u64().unwrap_or(0),
        would_at: v["would_at"].as_u64(),
        would_until: v["would_until"].as_u64(),
        started_at: v["started_at"].as_u64(),
        before_build: v["before_build"].as_u64().unwrap_or(0),
        build: v["build"].as_u64(),
        outcome: text(&v["outcome"]),
        not_before_ms: v["not_before_ms"].as_u64(),
        why: text(&v["why"]).unwrap_or_default(),
        waits: v["waits"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|w| Some((w[0].as_u64()?, text(&w[1])?)))
            .collect(),
    }
}

/// The kept record; empty when there is none or it cannot be read.
pub fn load(d: &Daemon) -> Record {
    let v: Value = d
        .store
        .meta(KEY)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let nights = v["nights"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| Night {
            day: n["day"].as_i64().unwrap_or(0),
            start_ms: n["start_ms"].as_u64().unwrap_or(0),
            end_ms: n["end_ms"].as_u64().unwrap_or(0),
            order: n["order"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|k| k.as_str().map(String::from))
                .collect(),
            trains: n["trains"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, t)| (k.clone(), train_of(t)))
                .collect(),
        })
        .collect();
    Record { nights }
}

pub(super) fn save(d: &Daemon, r: &Record) {
    let nights: Vec<Value> = r
        .nights
        .iter()
        .map(|n| {
            let trains: serde_json::Map<String, Value> = n
                .trains
                .iter()
                .map(|(k, t)| (k.clone(), train_json(t)))
                .collect();
            json!({
                "day": n.day, "start_ms": n.start_ms, "end_ms": n.end_ms,
                "order": n.order, "trains": trains,
            })
        })
        .collect();
    let text = json!({ "nights": nights }).to_string();
    if let Err(e) = d.store.edit_meta(KEY, move |old| {
        (old.as_deref() != Some(text.as_str())).then_some(text)
    }) {
        tracing::warn!("cannot keep the release night's record: {e}");
    }
}
