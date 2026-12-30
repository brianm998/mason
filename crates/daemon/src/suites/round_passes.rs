// SPDX-License-Identifier: GPL-3.0-or-later
//! What each round of a landing batch passed, for its later rounds (#4465, decision 4494).
//!
//! A new round is assembled on the new base tip, so no kept run of the batch matches it. The
//! tests an earlier round passed still answer the same when what the selection picks for the
//! difference between the two trees leaves them out. This module keeps, per batch, the tree of
//! each round, what passed on it and what was red. It decides nothing: landing asks the
//! selection and applies what a member's passes are subject to as well.
//!
//! One file per batch in the landing directory, so that a round after a restart finds it.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// How many rounds of a batch are kept, the newest ones.
const KEPT: usize = 8;

/// One verification of one round.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Round {
    pub round: u64,
    /// The tree the suites ran over.
    pub tree: String,
    /// Under `member_passes = "overlap"`, the files the batch had changed then: a member that
    /// left since still counts as a side that changed them. `None` when they could not be read.
    pub own: Option<BTreeSet<String>>,
    /// The tests that passed, by the suite family's key.
    pub passed: BTreeMap<String, BTreeSet<String>>,
    /// The tests seen red.
    pub reds: BTreeSet<String>,
}

pub(crate) fn file(landing_dir: &Path, project: &str, batch: u64) -> PathBuf {
    landing_dir.join(format!("rounds-{project}-{batch}.json"))
}

/// The rounds kept in `file`, oldest first. Nothing when it cannot be read.
pub(crate) fn read(file: &Path) -> Vec<Round> {
    std::fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Add `round` to `file`. A record that cannot be written only makes later rounds run more.
pub(crate) fn add(file: &Path, round: Round) {
    let mut all = read(file);
    all.push(round);
    let old = all.len().saturating_sub(KEPT);
    all.drain(..old);
    let written = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(file, serde_json::to_vec(&all)?));
    if let Err(e) = written {
        tracing::warn!("could not keep what this round of the batch passed: {e}");
    }
}

/// Whether the definition or one of its lists differs between the tree `from` and `wt`'s head:
/// a change no selection reads.
pub(crate) fn definition_moved(wt: &Path, from: &str) -> bool {
    mason_landing::git::run(
        wt,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            from,
            "HEAD",
            "--",
            ".mason",
        ],
    )
    .map_or(true, |d| !d.trim().is_empty())
}
