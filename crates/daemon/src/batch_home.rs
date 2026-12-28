// SPDX-License-Identifier: GPL-3.0-or-later

//! A landing batch keeps its checks on the node slot that built it (#3169).
//!
//! Every round, fold re-check and post-land check of a batch used to be placed on its own, so one
//! batch could build on a different slot (or host) each time, and a cold `target` meant a full
//! rebuild. Now the batch has a home: the node, and the slot on it, of its first build. Later
//! checks ask for that node first, with the batch's slot key so the node gives them the same slot,
//! and wait for it up to `[nodes] home_wait` (default 300 s) when it is full. They leave it only
//! when the node is unusable or has stayed full past the wait; the step text then says why.
//!
//! This holds under `[nodes] coordinator_only` too: that excludes this Mac, not a warm node.
//! [`decide`] is pure: the clock and what the nodes report are given. The home is kept in
//! `batch_homes.json` in the data directory, so a restart keeps it.

use crate::place::NodeRoom;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

/// Homes of batches older than this are dropped when a new one is written.
const KEEP_MS: u64 = 7 * 86_400_000;
/// Most homes kept.
const KEEP_N: usize = 400;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Home {
    /// The node of the batch's first build; empty once the batch has left it.
    pub nid: String,
    pub name: String,
    /// The node's slot that built it (1-based), once the node said which.
    pub slot: Option<u32>,
    /// Since when the home node has had no free unit; `None` while it has room.
    pub full_since: Option<u64>,
    /// When a check last asked for it.
    pub last_ms: u64,
    /// Why the batch left a home, oldest first.
    pub left: Vec<String>,
}

impl Home {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "nid": self.nid, "name": self.name, "slot": self.slot,
            "full_since": self.full_since, "last_ms": self.last_ms, "left": self.left,
        })
    }

    fn from_json(v: &serde_json::Value) -> Option<Home> {
        Some(Home {
            nid: v["nid"].as_str()?.to_string(),
            name: v["name"].as_str()?.to_string(),
            slot: v["slot"].as_u64().map(|s| s as u32),
            full_since: v["full_since"].as_u64(),
            last_ms: v["last_ms"].as_u64().unwrap_or(0),
            left: v["left"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
        })
    }

    pub fn new(nid: &str, name: &str, now: u64, left: Vec<String>) -> Home {
        Home {
            nid: nid.into(),
            name: name.into(),
            slot: None,
            full_since: None,
            last_ms: now,
            left,
        }
    }

    /// "node marmot, slot 6" or "node marmot".
    pub fn text(&self) -> String {
        match self.slot {
            Some(s) => format!("node {}, slot {s}", self.name),
            None => format!("node {}", self.name),
        }
    }
}

/// What to do with a check of a batch that has a home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Go to the home node; the text is the step's reason.
    Stay {
        full_since: Option<u64>,
        why: String,
    },
    /// The batch leaves its home; the text says why. Placement is then as for any check.
    Leave { why: String },
}

/// The slot key a batch's checks send to the node, so it hands them the slot that built the batch.
pub fn slot_key(batch: u64) -> String {
    format!("landing-batch-{batch}")
}

/// The batch number of a landing check's id (`b1825-r2-fold-fast-cargo-workspace0` is 1825).
pub fn batch_of(id: &str) -> Option<u64> {
    let first = id.split('-').next()?;
    first
        .strip_prefix('b')
        .filter(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_digit()))
        .and_then(|r| r.parse().ok())
}

/// The home node's state now: free (in `rooms`), full (in `full`), up but not for this check
/// (in `usable`), or gone. Pure.
pub fn decide(
    h: &Home,
    rooms: &[NodeRoom],
    full: &[NodeRoom],
    usable: &[String],
    now: u64,
    wait_ms: u64,
) -> Step {
    let on = match h.slot {
        Some(_) => "on its home slot",
        None => "on its home node",
    };
    if rooms.iter().any(|n| n.nid == h.nid) {
        return Step::Stay {
            full_since: None,
            why: format!("batch home: {} ({on})", h.text()),
        };
    }
    if full.iter().any(|n| n.nid == h.nid) {
        let since = h.full_since.unwrap_or(now);
        let waited = now.saturating_sub(since);
        if waited <= wait_ms {
            return Step::Stay {
                full_since: Some(since),
                why: format!(
                    "batch home: {} is full, waiting for it ({} s of {} s)",
                    h.text(),
                    waited / 1000,
                    wait_ms / 1000
                ),
            };
        }
        return Step::Leave {
            why: format!(
                "{} was full for {} s (the wait is {} s)",
                h.text(),
                waited / 1000,
                wait_ms / 1000
            ),
        };
    }
    if usable.contains(&h.nid) {
        return Step::Leave {
            why: format!("{} does not take this check", h.text()),
        };
    }
    Step::Leave {
        why: format!("{} is unusable", h.text()),
    }
}

type Key = String;

fn key(project: &str, batch: u64) -> Key {
    format!("{project}:{batch}")
}

fn file(data: &Path) -> std::path::PathBuf {
    data.join("batch_homes.json")
}

static LOCK: Mutex<()> = Mutex::new(());

fn read(data: &Path) -> BTreeMap<Key, Home> {
    std::fs::read_to_string(file(data))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| {
            v.as_object().map(|o| {
                o.iter()
                    .filter_map(|(k, h)| Some((k.clone(), Home::from_json(h)?)))
                    .collect()
            })
        })
        .unwrap_or_default()
}

fn write(data: &Path, mut m: BTreeMap<Key, Home>, now: u64) {
    m.retain(|_, h| now.saturating_sub(h.last_ms) <= KEEP_MS);
    while m.len() > KEEP_N {
        let oldest = m
            .iter()
            .min_by_key(|(_, h)| h.last_ms)
            .map(|(k, _)| k.clone());
        match oldest {
            Some(k) => m.remove(&k),
            None => break,
        };
    }
    let f = file(data);
    let tmp = f.with_extension("json.tmp");
    let v: serde_json::Map<String, serde_json::Value> =
        m.iter().map(|(k, h)| (k.clone(), h.to_json())).collect();
    if std::fs::write(&tmp, serde_json::Value::Object(v).to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, &f);
    }
}

/// The batch's home, if it has one.
pub fn get(data: &Path, project: &str, batch: u64) -> Option<Home> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read(data).get(&key(project, batch)).cloned()
}

pub fn put(data: &Path, project: &str, batch: u64, h: Home) {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = read(data);
    let now = h.last_ms;
    m.insert(key(project, batch), h);
    write(data, m, now);
}

/// A job of the batch ran on `nid`'s slot `slot`: that is the home's slot when the home is that
/// node and has no slot yet, or the batch's first build when it has no home.
pub fn record_slot(
    data: &Path,
    project: &str,
    batch: u64,
    nid: &str,
    name: &str,
    slot: u32,
    now: u64,
) {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = read(data);
    let h = m
        .entry(key(project, batch))
        .or_insert_with(|| Home::new(nid, name, now, vec![]));
    if h.nid.is_empty() {
        // The batch left its home: its next build is the new one.
        *h = Home::new(nid, name, now, std::mem::take(&mut h.left));
    }
    if h.nid == nid && h.slot.is_none() {
        h.slot = Some(slot);
    }
    h.last_ms = now;
    write(data, m, now);
}

/// The reasons the batch left a home, for the step text and the batch view.
pub fn left(data: &Path, project: &str, batch: u64) -> Vec<String> {
    get(data, project, batch).map_or_else(Vec::new, |h| h.left)
}

/// Forget a batch's home (it landed or was dropped).
pub fn forget(data: &Path, project: &str, batch: u64) {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = read(data);
    if m.remove(&key(project, batch)).is_some() {
        write(data, m, crate::daemon::now_ms());
    }
}

/// Record the decision of [`decide`] for a batch's home and return it.
pub fn apply(data: &Path, project: &str, batch: u64, h: &Home, step: &Step, now: u64) -> Step {
    let mut n = h.clone();
    n.last_ms = now;
    match step {
        Step::Stay { full_since, .. } => n.full_since = *full_since,
        Step::Leave { why } => {
            n.left.push(why.clone());
            n.nid.clear();
            n.slot = None;
            n.full_since = None;
        }
    }
    put(data, project, batch, n);
    step.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(nid: &str) -> NodeRoom {
        NodeRoom {
            nid: nid.into(),
            name: nid.into(),
            free: 1,
            warm: true,
            die_c: None,
            ..Default::default()
        }
    }

    #[test]
    fn the_batch_number_is_read_from_a_landing_check_id() {
        assert_eq!(batch_of("b1825-r2-fold-fast-cargo-workspace0"), Some(1825));
        assert_eq!(batch_of("t5r2-base"), None);
        assert_eq!(batch_of("b-x"), None);
    }

    #[test]
    fn a_home_that_is_gone_is_left_and_a_full_one_is_waited_for() {
        let mut h = Home::new("n1", "marmot", 0, vec![]);
        h.slot = Some(6);
        assert!(matches!(
            decide(&h, &[room("n1")], &[], &[], 5, 300_000),
            Step::Stay {
                full_since: None,
                ..
            }
        ));
        assert!(matches!(
            decide(&h, &[], &[room("n1")], &[], 5, 300_000),
            Step::Stay {
                full_since: Some(5),
                ..
            }
        ));
        assert!(matches!(
            decide(&h, &[], &[], &[], 5, 300_000),
            Step::Leave { .. }
        ));
    }
}
