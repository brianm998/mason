// SPDX-License-Identifier: GPL-3.0-or-later

//! The record of this night and the one before (task 4291), kept as JSON in the store's `meta`
//! table so that a restart neither repeats nor forgets a night.

use crate::daemon::Daemon;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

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
    /// `starting`, `waiting`, `skipped`, `done` or `unknown`: the last look's answer (task 4299).
    pub state: String,
    /// When it is expected to start, and the latest it may (task 4299).
    pub expected_ms: Option<u64>,
    pub latest_ms: Option<u64>,
    /// When the last ready build was made (task 4299).
    pub ready_ms: Option<u64>,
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
    /// Projects the owner asked to build first tonight, in that order (task 4292).
    pub first: Vec<String>,
    /// Projects the owner asked not to build tonight.
    pub skip: BTreeSet<String>,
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
        "state": t.state, "expected_ms": t.expected_ms, "latest_ms": t.latest_ms,
        "ready_ms": t.ready_ms,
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
        state: text(&v["state"]).unwrap_or_default(),
        expected_ms: v["expected_ms"].as_u64(),
        latest_ms: v["latest_ms"].as_u64(),
        ready_ms: v["ready_ms"].as_u64(),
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
    parse(d.store.meta(KEY).ok().flatten().as_deref())
}

fn parse(text: Option<&str>) -> Record {
    let v: Value = text
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let names = |v: &Value| {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|k| k.as_str().map(String::from))
            .collect::<Vec<_>>()
    };
    let nights = v["nights"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| Night {
            day: n["day"].as_i64().unwrap_or(0),
            start_ms: n["start_ms"].as_u64().unwrap_or(0),
            end_ms: n["end_ms"].as_u64().unwrap_or(0),
            order: names(&n["order"]),
            first: names(&n["first"]),
            skip: names(&n["skip"]).into_iter().collect(),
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

fn text(r: &Record) -> String {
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
                "order": n.order, "trains": trains, "first": n.first, "skip": n.skip,
            })
        })
        .collect();
    json!({ "nights": nights }).to_string()
}

fn write(d: &Daemon, edit: impl FnOnce(Record) -> Record + Send + 'static) -> Result<(), String> {
    d.store
        .edit_meta(KEY, move |old| {
            let new = text(&edit(parse(old.as_deref())));
            (old.as_deref() != Some(new.as_str())).then_some(new)
        })
        .map_err(|e| format!("cannot keep the release night's record: {e}"))
}

/// Keep what the scheduler's tick saw and did. The owner's requests are the stored ones: one
/// may have been made while the tick was starting a build.
pub(super) fn save(d: &Daemon, r: &Record) {
    let mut new = r.clone();
    let saved = write(d, move |kept| {
        for n in &mut new.nights {
            if let Some(k) = kept.nights.iter().find(|k| k.day == n.day) {
                n.first = k.first.clone();
                n.skip = k.skip.clone();
            }
        }
        let newest = new.nights.last().map(|n| n.day);
        new.nights
            .extend(kept.nights.into_iter().filter(|k| Some(k.day) > newest));
        trim(&mut new);
        new
    });
    if let Err(e) = saved {
        tracing::warn!("{e}");
    }
}

fn trim(r: &mut Record) {
    let extra = r.nights.len().saturating_sub(2);
    r.nights.drain(..extra);
}

/// Change the requests of the night `at`, adding its record when there is none yet.
pub(super) fn ask(
    d: &Daemon,
    at: mason_core::release_night::Night,
    change: impl FnOnce(&mut Night) + Send + 'static,
) -> Result<(), String> {
    write(d, move |mut r| {
        let i = match r.nights.iter().position(|n| n.day == at.day) {
            Some(i) => i,
            None => {
                let i = r.nights.partition_point(|n| n.day < at.day);
                r.nights.insert(
                    i,
                    Night {
                        day: at.day,
                        start_ms: at.start_ms,
                        end_ms: at.end_ms,
                        ..Default::default()
                    },
                );
                i
            }
        };
        change(&mut r.nights[i]);
        trim(&mut r);
        r
    })
}
