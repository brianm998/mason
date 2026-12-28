// SPDX-License-Identifier: GPL-3.0-or-later

//! How wide a landing batch's split run is on GitHub (decision 2423).
//!
//! A landing batch runs one at a time, so its cargo-workspace run is the queue's serial
//! bottleneck, and a big narrowed pick on one runner hits GitHub's 60 minute limit. A pick that
//! is long or big is split, but the split is bounded: at most [`LANDING_MAX_SHARDS`] shards, and
//! never more runners at once than half the `gha` pool or what is free now (at least one), so the
//! batch never waits for all its runners together while task checks starve. Shards that do not
//! fit start in later waves, as the first ones finish and give their units back.

use crate::daemon::Daemon;

/// The most shards a landing batch's narrowed run is split into.
pub const LANDING_MAX_SHARDS: u32 = 4;

/// More name filters than this in a pick with no recorded time make it big: its tests are many
/// even though the estimate is missing.
pub const BIG_FILTER_COUNT: usize = 100;

/// How many shards a narrowed landing run is split into when its suite asks for `shards`.
pub fn split_count(shards: u32) -> u32 {
    shards.min(LANDING_MAX_SHARDS)
}

/// How many of `shards` shards run at the same time: at most half of the runner pool (`pool`
/// units), at most the units free now, and at least one.
pub fn width(shards: u32, pool: u32, free: u32) -> u32 {
    shards
        .clamp(1, LANDING_MAX_SHARDS)
        .min(pool / 2)
        .min(free)
        .max(1)
}

/// The shards (1-based) of a run split `shards` ways, in the waves that start `width` at a time.
/// A width of 0 or one that covers every shard is a single wave.
pub fn waves(shards: u32, width: u32) -> Vec<Vec<u32>> {
    let all: Vec<u32> = (1..=shards.max(1)).collect();
    if width == 0 || width >= shards {
        return vec![all];
    }
    all.chunks(width as usize).map(|c| c.to_vec()).collect()
}

/// The runner units of `runs_on`'s pools that are free for a landing run now: what each pool's
/// limit leaves after the units held by work below the landing band. A landing batch ranks ahead
/// of that work, so units that other requests merely wait for do not count as busy, and each
/// wave reads this again. The second number is the `gha` pool's limit.
pub fn pool_now(d: &Daemon, runs_on: &str) -> (u32, u32) {
    let pool = d.broker.limit(mason_scheduler::GHA).unwrap_or(0);
    let free = crate::remote::units_for(runs_on, 1)
        .keys()
        .filter_map(|k| {
            Some(
                d.broker
                    .limit(k)?
                    .saturating_sub(d.broker.units_held_below_landing(k)),
            )
        })
        .min()
        .unwrap_or(u32::MAX);
    (pool, free)
}

/// [`width`] for a run on `runs_on` read from the broker now.
pub fn width_now(d: &Daemon, runs_on: &str, shards: u32) -> u32 {
    let (pool, free) = pool_now(d, runs_on);
    // A pool that is not declared has no limit to take half of.
    let pool = if pool == 0 { u32::MAX } else { pool };
    width(shards, pool, free)
}

/// Is a pick with no recorded time big enough to split anyway (decision 2423)? It names a whole
/// crate (a `-p` group with no target flag), the daemon's `it` target, or more than
/// [`BIG_FILTER_COUNT`] name filters.
pub fn is_big(groups: &[String]) -> bool {
    let target = |h: &str| {
        h.split_whitespace()
            .any(|w| w == "--test" || w == "--lib" || w == "--bins" || w == "--doc" || w == "--bin")
    };
    let mut filters = 0usize;
    for g in groups {
        let (head, tail) = match g.split_once(" -- ") {
            Some((h, t)) => (h.trim(), t),
            None => (g.trim(), ""),
        };
        filters += tail.split_whitespace().count();
        let whole_crate = head.split_whitespace().any(|w| w == "-p") && !target(head);
        let words: Vec<&str> = head.split_whitespace().collect();
        let daemon_it = words.windows(2).any(|w| w == ["-p", "mason-daemon"])
            && words.windows(2).any(|w| w == ["--test", "it"]);
        if whole_crate || daemon_it {
            return true;
        }
    }
    filters > BIG_FILTER_COUNT
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn width_is_the_least_of_four_half_the_pool_and_the_free_units_and_at_least_one() {
        assert_eq!(width(8, 18, 18), 4);
        assert_eq!(width(4, 18, 18), 4);
        assert_eq!(width(4, 6, 18), 3);
        assert_eq!(width(4, 18, 2), 2);
        assert_eq!(width(4, 18, 0), 1);
        assert_eq!(width(4, 1, 5), 1);
        assert_eq!(width(2, 18, 18), 2);
        assert_eq!(width(0, 18, 18), 1);
        assert_eq!(width(4, 18, 3), 3);
        assert_eq!(width(4, 2, 18), 1);
        assert_eq!(width(8, 40, 40), 4);
    }

    #[test]
    fn waves_start_width_shards_at_a_time_and_the_rest_follow() {
        assert_eq!(waves(4, 2), vec![vec![1, 2], vec![3, 4]]);
        assert_eq!(waves(4, 3), vec![vec![1, 2, 3], vec![4]]);
        assert_eq!(waves(4, 4), vec![vec![1, 2, 3, 4]]);
        assert_eq!(waves(4, 0), vec![vec![1, 2, 3, 4]]);
        assert_eq!(waves(4, 1).len(), 4);
        assert_eq!(split_count(8), 4);
        assert_eq!(split_count(3), 3);
    }

    #[test]
    fn a_pick_is_big_when_it_names_a_whole_crate_or_the_daemon_it_target_or_many_filters() {
        // The shape of batch 1508: a whole crate beside name-filtered groups.
        assert!(is_big(&g(&[
            "-p mason-landing",
            "-p mason-daemon --test it -- a:: b::"
        ])));
        assert!(is_big(&g(&["-p mason-daemon --test it"])));
        assert!(is_big(&g(&[
            "-p mason-daemon --test it -- landing_floor::"
        ])));
        // Whole test targets of other crates are small.
        assert!(!is_big(&g(&[
            "-p mason-landing --test batch",
            "-p mason-store --lib"
        ])));
        let many = format!("-p mason-core --test x -- {}", "m:: ".repeat(101));
        assert!(is_big(&[many]));
        let few = format!("-p mason-core --test x -- {}", "m:: ".repeat(5));
        assert!(!is_big(&[few]));
        assert!(!is_big(&[]));
    }
}
