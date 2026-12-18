// SPDX-License-Identifier: GPL-3.0-or-later

//! The one green store every test runner reads (#3124, decision 2920).
//!
//! A test that passed on a tree is recorded once, whichever host ran it (GitHub, a node, this
//! Mac) and whichever suite of a family ran it (`cargo-unit` and `cargo-workspace` run the same
//! tests): the key is the project, the family's definition hash and the tree. The complete
//! listing of a whole run stays under the suite's own hash, because a `cargo-unit` build holds
//! no integration target and so proves nothing of a workspace build.

use super::*;

/// The host kind of every row of `test_greens` and `test_green_runs` the daemon writes.
pub const GREEN_KIND: &str = "tree";

/// Suites that run the same tests under different commands, and share their per-test rows.
const CARGO_FAMILY: &[&str] = &["cargo-workspace", "cargo-unit"];

/// The hash that keys the per-test greens and reds of `suite`: that of the family's lead suite
/// (`cargo-workspace`) when `suite` is a member and the definition has the lead, else the
/// suite's own [`evidence_hash_of`].
pub fn family_hash(def: &Definition, suite: &Suite) -> String {
    if CARGO_FAMILY.contains(&suite.name.as_str()) {
        if let Some(lead) = def.testing.suite(CARGO_FAMILY[0]) {
            return suite_def_hash(def, lead);
        }
    }
    evidence_hash_of(def, suite)
}

/// Whether a whole run of `suite` on `tree` has finished green, so the tree was built whole and
/// every test of the suite ran: the run that proved it. The build floor skips building a tree
/// the test step already built (#3124).
pub fn built_on_tree(
    store: &mason_store::Store,
    project: &str,
    def: &Definition,
    suite: &Suite,
    tree: &str,
) -> Option<String> {
    if tree.is_empty() {
        return None;
    }
    store
        .test_green_run(project, &evidence_hash_of(def, suite), tree, GREEN_KIND)
        .ok()
        .flatten()
        .map(|(_, run)| run)
}

/// The run that proved every one of `suites` whole on `tree`, as the post-land whole test does
/// (the first run named), or `None` when one suite has no complete listing there. The nightly
/// skips a tip this proves (#3124).
pub fn proved_whole(
    store: &mason_store::Store,
    project: &str,
    def: &Definition,
    suites: &[String],
    tree: &str,
) -> Option<String> {
    let mut first = None;
    for n in suites {
        let s = def.testing.suite(n)?;
        let run = built_on_tree(store, project, def, s, tree)?;
        first.get_or_insert(run);
    }
    first
}
