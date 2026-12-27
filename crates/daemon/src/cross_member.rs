// SPDX-License-Identifier: GPL-3.0-or-later

//! A landing batch reruns only what another change could have touched (#3133, decision 2965).
//!
//! Each member's testing step already passed tests on the member's own tree. Such a test answers
//! the same on the batch's tree when the selection landing narrows with, asked what differs
//! between the two trees, does not pick it. That one difference holds the other members' changes,
//! what the base gained, resolved conflicts, regenerated files and fix-forward commits.
//!
//! Pure given each member's passed names and what the selection picks for it
//! ([`crate::suites::picked_since`]). The names go to [`crate::group_run::apply`], which leaves
//! them out of whole targets too. A project needs no test groups for this.

use std::collections::BTreeSet;

/// One batch member as this module sees it.
#[derive(Clone, Debug, Default)]
pub struct Member {
    /// Full libtest names its testing step passed on the member's own tree.
    pub passed: BTreeSet<String>,
    /// The tests the selection picks for what differs since that tree; `None` when it cannot
    /// say, and runs the suite whole.
    pub picked: Option<BTreeSet<String>>,
}

/// The passed tests that need not run again: those at least one member passed and the selection
/// does not pick for it. `places` says how many tests of the worktree hold a name: one held by
/// none cannot be placed by the selection, and one held by two may have passed in the other.
pub fn droppable(members: &[Member], places: &dyn Fn(&str) -> usize) -> BTreeSet<String> {
    members
        .iter()
        .filter_map(|m| Some((m, m.picked.as_ref()?)))
        .flat_map(|(m, picked)| m.passed.iter().filter(|n| !picked.contains(*n)))
        .filter(|n| places(n) == 1)
        .cloned()
        .collect()
}
