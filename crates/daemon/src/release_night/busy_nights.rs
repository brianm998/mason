// SPDX-License-Identifier: GPL-3.0-or-later

//! How many nights a train was skipped because the pipeline was busy (task 4297, decision
//! 4469), kept in the store's `meta` table: the record of the nights holds only two. A build of
//! the train newer than the last counted skip ends the count.

use crate::daemon::Daemon;
use serde_json::{json, Value};

const KEY: &str = "release_night_busy";

fn load(text: Option<&str>) -> Value {
    text.and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| json!({}))
}

/// What a tick knows of one train tonight.
pub(super) struct At<'a> {
    /// `project/train`.
    pub(super) key: &'a str,
    pub(super) day: i64,
    pub(super) newest_build: u64,
    /// `watch` counts apart from `on`: its skips are only what would have happened.
    pub(super) watch: bool,
}

/// The nights before tonight that count.
fn before_tonight(entry: &Value, at: &At) -> u32 {
    let ended = entry["watch"] != at.watch
        || entry["after"]
            .as_u64()
            .is_none_or(|after| at.newest_build > after);
    if ended {
        return 0;
    }
    let tonight = u32::from(entry["day"] == at.day);
    (entry["nights"].as_u64().unwrap_or(0) as u32).saturating_sub(tonight)
}

pub(super) fn of(d: &Daemon, at: &At) -> u32 {
    let all = load(d.store.meta(KEY).ok().flatten().as_deref());
    before_tonight(&all[at.key], at)
}

fn edit(d: &Daemon, change: impl FnOnce(&mut Value) + Send + 'static) {
    let done = d.store.edit_meta(KEY, move |old| {
        let mut all = load(old.as_deref());
        change(&mut all);
        let new = all.to_string();
        (old.as_deref() != Some(new.as_str())).then_some(new)
    });
    if let Err(e) = done {
        tracing::warn!("cannot keep the count of busy release nights: {e}");
    }
}

/// Tonight's skip, counted once however often it is seen.
pub(super) fn count(d: &Daemon, at: &At) {
    let entry = json!({
        "nights": of(d, at) + 1, "day": at.day, "after": at.newest_build, "watch": at.watch,
    });
    let key = at.key.to_string();
    edit(d, move |all| all[key] = entry);
}

/// `watch` would have started the train: no build will show it.
pub(super) fn reset(d: &Daemon, key: &str) {
    let key = key.to_string();
    edit(d, move |all| {
        if let Some(all) = all.as_object_mut() {
            all.remove(&key);
        }
    });
}
