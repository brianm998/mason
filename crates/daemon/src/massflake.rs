// SPDX-License-Identifier: GPL-3.0-or-later

//! A shard that dies and passes on rerun is not N flaky tests (task 3433).
//!
//! When a rerun turns many failed tests green at once, or every failed test of one binary, a
//! shard or the whole binary died (a missing helper, a killed process): that is a crash to fix.
//! It is recorded once, as a `shard_flake` health row, and never as per-test flaky rows, so
//! the auto-quarantine counts are not fed by it.

use crate::daemon::{now_ms, Daemon};
use std::collections::BTreeMap;
use std::sync::Arc;

/// A rerun that turns more tests than this from red to green is a shard failure.
pub const MASS_FLAKE: usize = 20;
/// Every flaky test of one binary, when at least this many, is a shard failure too.
pub const MIN_WHOLE_BINARY: usize = 5;
/// The health row kind.
pub const KIND: &str = "shard_flake";
const DAY_MS: u64 = 86_400_000;

/// Tests that flipped together: one binary (the first `::` segment of the name).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShardFlake {
    pub binary: String,
    pub count: usize,
    pub first: String,
}

impl ShardFlake {
    pub fn note(&self) -> String {
        format!(
            "{} tests of {} failed together and passed on rerun: a shard/binary failure, not {} flaky tests",
            self.count, self.binary, self.count
        )
    }
}

fn binary_of(test: &str) -> &str {
    test.split("::").next().unwrap_or(test)
}

/// Split the flaky tests into those that flaked alone and the shard failures.
pub fn split(tests: Vec<String>) -> (Vec<String>, Vec<ShardFlake>) {
    let total = tests.len();
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for t in &tests {
        groups
            .entry(binary_of(t).to_string())
            .or_default()
            .push(t.clone());
    }
    let whole_binary = groups.len() == 1 && total >= MIN_WHOLE_BINARY;
    let mut singles = vec![];
    let mut shards = vec![];
    for (binary, g) in groups {
        if total > MASS_FLAKE || g.len() > MASS_FLAKE || whole_binary {
            shards.push(ShardFlake {
                binary,
                count: g.len(),
                first: g[0].clone(),
            });
        } else {
            singles.extend(g);
        }
    }
    (singles, shards)
}

/// Record each shard failure once, and raise a finding when the same binary has two in a day.
pub fn record(d: &Arc<Daemon>, suite: &str, shards: &[ShardFlake]) {
    let now = now_ms();
    for s in shards {
        let detail = serde_json::json!({
            "suite": suite, "binary": s.binary, "count": s.count, "first": s.first,
        })
        .to_string();
        let _ = d.store.add_health(KIND, &s.binary, None, &detail, now);
        let today = d
            .store
            .health_since(&[KIND], now.saturating_sub(DAY_MS))
            .unwrap_or_default()
            .iter()
            .filter(|r| r.key == s.binary)
            .count();
        if today >= 2 {
            d.record_bug(
                "shard_flake_repeat",
                &format!(
                    "{}: {} had {today} shard failures in a day (passed on rerun): a crash to fix, not tests to quarantine",
                    suite, s.binary
                ),
            );
        }
    }
}

/// One-shot cleanup: delete the flaky rows of a step run (same task and suite within one minute) that holds
/// more than `limit` of them. Returns how many rows were deleted.
pub fn cleanup(d: &Arc<Daemon>, limit: usize) -> usize {
    d.store.delete_mass_flaky(limit).unwrap_or(0)
}
