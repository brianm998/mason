// SPDX-License-Identifier: GPL-3.0-or-later

//! A landing batch reruns only what crosses between its members (#3133, decision 2965).
//!
//! Each member's test step already ran its own tests green on its own tree. When the batch's
//! union pick names a test that one member ran green, and no *other* member changed anything the
//! test covers, the test answers the same on the union tree, so the batch need not run it again.
//! A test another member touches, one the coverage map does not know, and one whose name is not
//! unique in the map all stay in the pick.
//!
//! Pure given the coverage map, the members' changed files and their green test names.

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

/// The pick without what the members' own greens already prove.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trim {
    /// The groups that still run (a filtered group keeps only the filters it needs).
    pub kept: Vec<String>,
    /// How many tests of the pick were left out.
    pub skipped: usize,
}

impl Trim {
    pub fn note(&self, suite: &str, members: usize) -> String {
        format!(
            "{suite}: {} tests left out of the batch's pick: each ran green in its own member's test step and no other of the {members} members changes code it covers",
            self.skipped
        )
    }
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

/// Does any file of `others` change what test `key` sees? A file the map has never seen (and
/// that is not a doc) may be read by anything, so it reaches every test.
fn touched_by(cov: &CoverageMap, key: &str, own: &Member, others: &[&Member]) -> bool {
    let hits = |f: &String| reaches(cov, key, f) || (!is_doc(f) && !cov.knows(f));
    own.drift.iter().any(hits) || others.iter().any(|m| m.files.iter().any(hits))
}

/// The pick's selector and filters: `-p pkg --test it -- a b` gives (`pkg/it`, [a, b]). `None`
/// for a group without a filter, with several selectors, or with a flag among the filters.
fn filtered(group: &str) -> Option<(String, Vec<String>, String)> {
    let (head, tail) = group.split_once(" -- ")?;
    let words: Vec<&str> = head.split_whitespace().collect();
    let filters: Vec<String> = tail.split_whitespace().map(String::from).collect();
    if filters.is_empty() || filters.iter().any(|f| f.starts_with('-')) {
        return None;
    }
    let [p, pkg, sel @ ..] = words.as_slice() else {
        return None;
    };
    if *p != "-p" {
        return None;
    }
    let bin = match sel {
        ["--lib"] => covmap::bin_id(pkg, "lib", ""),
        ["--test", t] => covmap::bin_id(pkg, "test", t),
        ["--bin", b] => covmap::bin_id(pkg, "bin", b),
        _ => return None,
    };
    Some((bin, filters, head.to_string()))
}

/// The pick `groups` without the tests the members' own greens prove (see the module text).
pub fn trim_pick(cov: &CoverageMap, members: &[Member], groups: &[String]) -> Trim {
    // A name that two binaries share cannot be tied to the green that was logged for it.
    let mut homes: BTreeMap<&str, usize> = BTreeMap::new();
    for k in cov.test_keys() {
        if let Some((_, name)) = covmap::split_key(k) {
            *homes.entry(name).or_default() += 1;
        }
    }
    let droppable = |bin: &str, name: &str| -> bool {
        if homes.get(name).copied() != Some(1) {
            return false;
        }
        let key = covmap::test_key(bin, name);
        if !cov.has_test(&key) {
            return false;
        }
        members.iter().enumerate().any(|(i, m)| {
            m.greens.contains(name) && {
                let others: Vec<&Member> = members
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| *j != i)
                    .map(|(_, o)| o)
                    .collect();
                !touched_by(cov, &key, m, &others)
            }
        })
    };
    let mut out = Trim::default();
    for g in groups {
        let Some((bin, filters, head)) = filtered(g) else {
            out.kept.push(g.clone());
            continue;
        };
        let mut left = vec![];
        let mut skipped = 0;
        for f in &filters {
            let hit: Vec<&str> = cov
                .tests_of_bin(&bin)
                .filter(|n| n.contains(f.as_str()))
                .collect();
            if !hit.is_empty() && hit.iter().all(|n| droppable(&bin, n)) {
                skipped += hit.len();
            } else {
                left.push(f.clone());
            }
        }
        out.skipped += skipped;
        if left.len() == filters.len() {
            out.kept.push(g.clone());
        } else if !left.is_empty() {
            out.kept.push(format!("{head} -- {}", left.join(" ")));
        }
    }
    out
}
