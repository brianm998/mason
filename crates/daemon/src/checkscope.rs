// SPDX-License-Identifier: GPL-3.0-or-later

//! What an agent's `run_check` may run, and where (#3127, decision 2966).
//!
//! A develop check held more GitHub runners than any other work and sometimes ran
//! `cargo-workspace` whole, though the test step does not reuse such a green unless the tree is
//! the same. So a check runs the impact pick of the task's diff, never the cargo suite whole; it
//! takes one runner, not a shard set; and it goes to a node when the node's expected finish is
//! within `[order] node_prefer_pct` of GitHub's. All three are decided here, with no I/O, and
//! `jobs.rs` asks.

/// The suite a develop check must never run whole.
pub const NEVER_WHOLE: &str = crate::suites::CARGO_SUITE;

/// Whether `suite` may run whole in this call. `develop_check` is an agent's plain `run_check`:
/// not the submit gate, not a diagnostic run. The test step and the landing batch are not asked.
/// `full: true` widens the exit scripts, never the cargo suite.
pub fn may_run_whole(suite: &str, develop_check: bool) -> bool {
    !(develop_check && suite == NEVER_WHOLE)
}

/// The shard count a develop check gives `suite`: 0, one runner. `develop_check` as above.
pub fn shards_for(shards: u32, develop_check: bool) -> u32 {
    if develop_check {
        0
    } else {
        shards
    }
}

/// Does a node win? Its expected finish is at most `pct` percent later than GitHub's (or
/// earlier). A node with no estimate does not win; GitHub with none lets any node win.
pub fn node_wins(node_ms: Option<u64>, github_ms: Option<u64>, pct: u32) -> bool {
    match (node_ms, github_ms) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(n), Some(g)) => u128::from(n) * 100 <= u128::from(g) * (100 + u128::from(pct)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cargo_suite_never_runs_whole_in_a_develop_check_only() {
        assert!(!may_run_whole("cargo-workspace", true));
        assert!(may_run_whole("cargo-workspace", false));
        assert!(may_run_whole("exit-scripts", true));
    }

    #[test]
    fn a_develop_check_takes_one_runner() {
        assert_eq!(shards_for(4, true), 0);
        assert_eq!(shards_for(4, false), 4);
    }

    #[test]
    fn a_node_within_the_margin_wins() {
        assert!(node_wins(Some(120), Some(100), 25));
        assert!(!node_wins(Some(126), Some(100), 25));
        assert!(node_wins(Some(5), None, 0));
        assert!(!node_wins(None, Some(5), 100));
    }
}
