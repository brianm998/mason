// SPDX-License-Identifier: GPL-3.0-or-later

//! A landing batch reruns only what another change could have touched (#3133, decision 2965).
//!
//! Each member's testing step already passed tests on the member's own tree. A passed test
//! answers the same on the batch's tree when nothing else in that tree changed what it covers:
//! no other member, nothing the base gained since the member's step (`drift`), and nothing
//! that is in no member and not in the base (`extra`: a fix, a resolved conflict). A test the
//! coverage map does not know, one whose name is not unique in it, and every test when a changed
//! file is one the map has never seen (not a doc), still runs.
//!
//! Pure given the coverage map, the changed files and the members' passed names. The names go
//! to [`crate::group_run::apply`], which leaves them out of whole targets too. A project needs
//! no test groups for this.

use crate::covmap::{self, CoverageMap};
use std::collections::{BTreeMap, BTreeSet};

/// One batch member as this module sees it.
#[derive(Clone, Debug, Default)]
pub struct Member {
    /// The files the member changes.
    pub files: BTreeSet<String>,
    /// Full libtest names its own test step ran green on its own tree.
    pub greens: BTreeSet<String>,
    /// The files that differ between the base its test step ran on and the batch's base: its
    /// own green did not see them.
    pub drift: BTreeSet<String>,
}

fn is_doc(f: &str) -> bool {
    f.starts_with("docs/") || f.ends_with(".md")
}

/// Does member file `f` reach test `key`: a function of `f` ran in it, or it opened `f`?
fn reaches(cov: &CoverageMap, key: &str, f: &str) -> bool {
    let prefix = format!("{f}::");
    cov.fns_of(key).any(|s| s.starts_with(&prefix))
        || cov
            .reads_of(key)
            .any(|r| r == f || (r.ends_with('/') && f.starts_with(r)))
}

/// What [`droppable`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Droppable {
    /// The passed tests that need not run again.
    pub names: BTreeSet<String>,
    /// Changed files the map has never seen: each may be read by any test.
    pub unknown: BTreeSet<String>,
}

/// Does a change that member `own` did not pass its tests with reach test `key`? A file the
/// map has never seen (and that is not a doc) may be read by anything, so it reaches every test.
fn touched_by(
    cov: &CoverageMap,
    key: &str,
    own: &Member,
    others: &[&Member],
    extra: &BTreeSet<String>,
) -> bool {
    let hits = |f: &String| reaches(cov, key, f) || (!is_doc(f) && !cov.knows(f));
    own.drift.iter().any(hits)
        || extra.iter().any(hits)
        || others.iter().any(|m| m.files.iter().any(hits))
}

/// The members' passed tests that nothing else in the batch's tree can have changed. `extra` is
/// what that tree holds that is in no member and not in the base.
pub fn droppable(cov: &CoverageMap, members: &[Member], extra: &BTreeSet<String>) -> Droppable {
    // A name that two binaries share cannot be tied to the pass that was logged for it.
    let mut homes: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for k in cov.test_keys() {
        if let Some((_, name)) = covmap::split_key(k) {
            homes.entry(name).or_default().push(k);
        }
    }
    let mut out = Droppable {
        unknown: members
            .iter()
            .flat_map(|m| m.files.iter().chain(&m.drift))
            .chain(extra)
            .filter(|f| !is_doc(f) && !cov.knows(f))
            .cloned()
            .collect(),
        ..Droppable::default()
    };
    for (i, m) in members.iter().enumerate() {
        let others: Vec<&Member> = members
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .map(|(_, o)| o)
            .collect();
        for name in &m.greens {
            let Some([key]) = homes.get(name.as_str()).map(Vec::as_slice) else {
                continue;
            };
            if !out.names.contains(name) && !touched_by(cov, key, m, &others, extra) {
                out.names.insert(name.clone());
            }
        }
    }
    out
}
