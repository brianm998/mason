// SPDX-License-Identifier: GPL-3.0-or-later
//! Placement by measured run time (#2029): how long the last runs of a suite took on each host
//! (a node's id, or `github`), what that says about where the next one should go, and when a
//! node that keeps cutting a suite off at its limit is left alone.
//!
//! The decisions are pure functions of the samples; the store holds the samples.

use crate::daemon::now_ms;
use crate::daemon::Daemon;

/// The host label of GitHub in the history.
pub const GITHUB: &str = "github";
/// Runs older than this are not counted.
pub const WINDOW_MS: u64 = 48 * 3_600_000;
/// Limit hits in a row on one node that keep the suite off it.
pub const LIMIT_STREAK: usize = 2;
/// How long the suite is kept off the node after them.
pub const LIMIT_REFUSED_MS: u64 = 30 * 60_000;

/// One finished run, newest first in every list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub ms: u64,
    pub wait_ms: u64,
    pub hit: bool,
    pub at_ms: u64,
}

/// What a comparison found when the node is too slow: all in ms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slow {
    pub node_ms: u64,
    pub node_n: usize,
    pub github_ms: u64,
    pub github_wait_ms: u64,
}

fn median(mut v: Vec<u64>) -> Option<u64> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    Some(v[v.len() / 2])
}

/// Is the node expected to take clearly longer than GitHub? `Some` when both hosts have history
/// and the node's median run time exceeds `slower_max_pct` percent of GitHub's median run time
/// plus its median wait for a runner. `None` for no history on either side, or `0` (off): the
/// run is placed as it was before. Pure.
pub fn too_slow(node: &[Sample], github: &[Sample], slower_max_pct: u32) -> Option<Slow> {
    too_slow_waiting(node, github, slower_max_pct, 0)
}

/// [`too_slow`] with `pool_wait_ms` added to GitHub's wait: how long a request for runner units
/// waits in the broker while the pool is full, which a run's pickup time does not show. Pure.
pub fn too_slow_waiting(
    node: &[Sample],
    github: &[Sample],
    slower_max_pct: u32,
    pool_wait_ms: u64,
) -> Option<Slow> {
    if slower_max_pct == 0 {
        return None;
    }
    let node_ms = median(node.iter().map(|s| s.ms).collect())?;
    let github_ms = median(github.iter().map(|s| s.ms).collect())?;
    let github_wait_ms =
        median(github.iter().map(|s| s.wait_ms).collect())?.saturating_add(pool_wait_ms);
    let allowed = (github_ms + github_wait_ms).saturating_mul(u64::from(slower_max_pct)) / 100;
    (node_ms > allowed).then_some(Slow {
        node_ms,
        node_n: node.len(),
        github_ms,
        github_wait_ms,
    })
}

/// Did the last [`LIMIT_STREAK`] runs on a node all reach their limit? A run that finished in
/// between ends the streak. Pure.
pub fn limit_streak(node: &[Sample]) -> bool {
    node.len() >= LIMIT_STREAK && node[..LIMIT_STREAK].iter().all(|s| s.hit)
}

pub(crate) fn span(ms: u64) -> String {
    if ms < 90_000 {
        format!("{} s", ms / 1000)
    } else {
        format!("{} min", (ms + 30_000) / 60_000)
    }
}

/// The reason a node was not chosen for being slow, for the `where` line and the wait reason.
pub fn slow_text(key: &str, node: &str, s: &Slow) -> String {
    let wait = if s.github_wait_ms >= 30_000 {
        format!(" plus {} for a runner", span(s.github_wait_ms))
    } else {
        String::new()
    };
    format!(
        "{key} takes {} on {node} (median of {}) and {}{wait} on GitHub: waiting for GitHub",
        span(s.node_ms),
        s.node_n,
        span(s.github_ms),
    )
}

/// The nodes of `rooms` that are not clearly slower than GitHub for `key`, and the reason for
/// each one left out. `node_runs` gives a node's samples by id; `github` is GitHub's. A node with
/// no history stays: it is tried. Pure.
pub fn without_slow(
    rooms: Vec<crate::place::NodeRoom>,
    key: &str,
    github: &[Sample],
    node_runs: &dyn Fn(&str) -> Vec<Sample>,
    slower_max_pct: u32,
) -> (Vec<crate::place::NodeRoom>, Vec<String>) {
    without_slow_waiting(rooms, key, github, node_runs, slower_max_pct, 0)
}

/// [`without_slow`] with the broker wait for GitHub runner units counted ([`too_slow_waiting`]).
pub fn without_slow_waiting(
    rooms: Vec<crate::place::NodeRoom>,
    key: &str,
    github: &[Sample],
    node_runs: &dyn Fn(&str) -> Vec<Sample>,
    slower_max_pct: u32,
    pool_wait_ms: u64,
) -> (Vec<crate::place::NodeRoom>, Vec<String>) {
    let mut said = Vec::new();
    let kept = rooms
        .into_iter()
        .filter(|r| {
            match too_slow_waiting(&node_runs(&r.nid), github, slower_max_pct, pool_wait_ms) {
                Some(slow) => {
                    said.push(slow_text(key, &r.name, &slow));
                    false
                }
                None => true,
            }
        })
        .collect();
    (kept, said)
}

/// The preference in force: the project's `[remote_runs] prefer` over `[nodes] prefer`. Pure.
pub fn effective_prefer(
    project: Option<crate::config::Prefer>,
    global: crate::config::Prefer,
) -> crate::config::Prefer {
    project.unwrap_or(global)
}

/// Does `prefer = "github"` keep a waiting run from moving to a node? Only where there is a
/// GitHub to wait for. Pure.
pub fn holds_for_github(prefer: crate::config::Prefer, github_possible: bool) -> bool {
    prefer == crate::config::Prefer::Github && github_possible
}

/// The reason a node is kept off a suite after limit hits.
pub fn limit_text(key: &str, node: &str) -> String {
    format!(
        "{key} reached its limit on {node} {LIMIT_STREAK} times in a row: kept off it for {} min",
        LIMIT_REFUSED_MS / 60_000
    )
}

/// How long a run now waits in the broker for GitHub runner units: nothing while the pool has
/// room and nobody queues for it; else the usual length of recent waits for it (`history`, the
/// ended waits for the `gha` resource, in ms, oldest first). A busy pool with no history counts
/// nothing. Pure.
pub fn pool_wait_ms(pool_busy: bool, history: &[u64]) -> u64 {
    if !pool_busy {
        return 0;
    }
    let recent = &history[history.len().saturating_sub(20)..];
    median(recent.to_vec()).unwrap_or(0)
}

/// [`pool_wait_ms`] with the waits that have not ended counted: while the pool is busy, a run
/// would wait at least as long as the oldest request now waiting for it already has
/// (`oldest_open_ms`), however short the ended waits were. Pure.
pub fn pool_wait_live_ms(pool_busy: bool, history: &[u64], oldest_open_ms: u64) -> u64 {
    if !pool_busy {
        return 0;
    }
    pool_wait_ms(true, history).max(oldest_open_ms)
}

/// Is `cmd` the whole of the suite: its own command, with no tests filtered out? Only whole runs
/// say how long the suite takes; a narrowed run of one or two tests would pull a host's median
/// far down and is not comparable with a whole run on the other host. Pure.
pub fn is_whole(suite_command: &str, cmd: &str, filtered: bool) -> bool {
    !filtered && !suite_command.is_empty() && suite_command == cmd
}

/// The configured command of `suite` in `project`, if there is one.
pub fn suite_command(d: &Daemon, project: &str, suite: &str) -> Option<String> {
    let pid = d.project_id_by_name(project)?;
    d.current_def(pid)
        .testing
        .suites
        .iter()
        .find(|s| s.name == suite)
        .map(|s| s.command.clone())
}

fn to_samples(rows: Vec<(u64, u64, bool, u64)>) -> Vec<Sample> {
    rows.into_iter()
        .map(|(ms, wait_ms, hit, at_ms)| Sample {
            ms,
            wait_ms,
            hit,
            at_ms,
        })
        .collect()
}

/// The runs of `key` of `project` on `host` in the last [`WINDOW_MS`], newest first.
pub fn samples(d: &Daemon, project: &str, key: &str, host: &str) -> Vec<Sample> {
    let since = now_ms().saturating_sub(WINDOW_MS);
    d.store
        .placement_times(project, key, host, since)
        .map(to_samples)
        .unwrap_or_default()
}

/// Snapshot the same history used for placement before this run enters it.
pub(crate) fn estimate(
    d: &Daemon,
    project: &str,
    suite: &str,
    host: &str,
    name: &str,
) -> Option<String> {
    let runs = samples(d, project, suite, host);
    let ms = median(runs.iter().map(|s| s.ms).collect())?;
    Some(format!("~{} on {name}, median of {}", span(ms), runs.len()))
}

/// Record a finished run. A run that hit its limit counts as `limit_ms`. After
/// [`LIMIT_STREAK`] limit hits in a row on a node, the suite is kept off that node for
/// [`LIMIT_REFUSED_MS`].
#[allow(clippy::too_many_arguments)]
pub fn record(
    d: &Daemon,
    project: &str,
    key: &str,
    host: &str,
    node_name: &str,
    ms: u64,
    wait_ms: u64,
    hit: bool,
) {
    if key.is_empty() {
        return;
    }
    let now = now_ms();
    let _ = d
        .store
        .record_placement_time(project, key, host, ms, wait_ms, hit, now);
    if hit && host != GITHUB && limit_streak(&samples(d, project, key, host)) {
        d.nodes.refuse_limit(
            host,
            project,
            key,
            &limit_text(key, node_name),
            now + LIMIT_REFUSED_MS,
        );
    }
}

/// How long a run waited for a runner, from the `where` text of a GitHub run
/// (`..., picked up after 6 s`).
pub fn pickup_ms(ran_on: &str) -> u64 {
    ran_on
        .split("picked up after ")
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .and_then(|n| n.parse::<u64>().ok())
        .map_or(0, |s| s * 1000)
}

/// Record a finished run on GitHub, from its result. A run with no run time and no limit hit
/// (a lost or stopped one) says nothing, and neither does a run that was not the whole suite
/// (`whole`, see [`is_whole`]). `ran_ms` is the whole run's wall time: the slowest shard of a
/// sharded one.
#[allow(clippy::too_many_arguments)]
pub fn record_github(
    d: &Daemon,
    project: &str,
    key: &str,
    whole: bool,
    ran_ms: Option<u64>,
    timed_out: bool,
    ran_on: &str,
    limit_ms: u64,
) {
    let ms = if timed_out { Some(limit_ms) } else { ran_ms };
    if let Some(ms) = ms.filter(|_| whole) {
        record(
            d,
            project,
            key,
            GITHUB,
            GITHUB,
            ms,
            pickup_ms(ran_on),
            timed_out,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(ms: u64, wait_ms: u64, hit: bool) -> Sample {
        Sample {
            ms,
            wait_ms,
            hit,
            at_ms: 0,
        }
    }
    const MIN: u64 = 60_000;

    #[test]
    fn a_node_far_slower_than_github_is_too_slow_and_the_text_says_why() {
        let node = vec![s(28 * MIN, 0, false); 10];
        let gh = vec![s(3 * MIN, 0, false); 4];
        let slow = too_slow(&node, &gh, 150).expect("slow");
        let t = slow_text("cargo-build", "marmot", &slow);
        assert_eq!(
            t,
            "cargo-build takes 28 min on marmot (median of 10) and 3 min on GitHub: waiting for GitHub"
        );
    }

    #[test]
    fn no_history_or_a_node_as_fast_or_a_factor_of_zero_is_not_slow() {
        let gh = vec![s(3 * MIN, 0, false); 4];
        assert_eq!(too_slow(&[], &gh, 150), None);
        assert_eq!(too_slow(&gh, &[], 150), None);
        assert_eq!(too_slow(&gh, &gh, 150), None);
        assert_eq!(too_slow(&[s(28 * MIN, 0, false)], &gh, 0), None);
    }

    #[test]
    fn the_wait_for_a_runner_counts_for_github() {
        let node = vec![s(10 * MIN, 0, false)];
        let gh = vec![s(3 * MIN, 8 * MIN, false)];
        // 10 against (3 + 8) * 1.5: the node is fine.
        assert_eq!(too_slow(&node, &gh, 150), None);
        let gh = vec![s(3 * MIN, 0, false)];
        assert!(too_slow(&node, &gh, 150).is_some());
    }

    #[test]
    fn a_busy_pool_wait_counts_for_github_and_an_idle_one_does_not() {
        let node = vec![s(13 * MIN, 0, false); 10];
        let gh = vec![s(19 * MIN, 4_000, false); 4];
        assert_eq!(too_slow_waiting(&node, &gh, 150, 0), None);
        // Narrowed runs would say 2 min: the node looks slow ...
        let narrowed = vec![s(2 * MIN, 4_000, false); 4];
        assert!(too_slow_waiting(&node, &narrowed, 150, 0).is_some());
        // ... until a busy pool's 20 min wait is counted.
        let waited = vec![20 * MIN; 5];
        let w = pool_wait_ms(true, &waited);
        assert_eq!(w, 20 * MIN);
        assert_eq!(too_slow_waiting(&node, &narrowed, 150, w), None);
        assert_eq!(pool_wait_ms(false, &waited), 0);
        assert_eq!(pool_wait_ms(true, &[]), 0);
        let (kept, said) = without_slow_waiting(
            vec![room("marmot")],
            "cargo-workspace",
            &narrowed,
            &|_| node.clone(),
            150,
            w,
        );
        assert_eq!((kept.len(), said.len()), (1, 0));
    }

    #[test]
    fn the_pool_wait_is_the_median_of_the_newest_waits_and_shows_in_the_text() {
        let mut history = vec![60 * MIN; 30];
        history.extend(vec![MIN; 20]);
        assert_eq!(pool_wait_ms(true, &history), MIN);
        let slow = too_slow_waiting(
            &[s(40 * MIN, 0, false)],
            &[s(3 * MIN, 0, false)],
            150,
            8 * MIN,
        )
        .expect("slow");
        assert!(slow_text("k", "marmot", &slow).contains("plus 8 min for a runner"));
    }

    #[test]
    fn an_open_wait_longer_than_the_node_run_keeps_a_node_three_times_slower() {
        // Clippy-like: GitHub 1 min run, 5 s pickup; the node takes 3 min (3x). Ended waits are
        // short (6 s) but a request has waited 2 h for a unit.
        let node = vec![s(3 * MIN, 0, false); 5];
        let gh = vec![s(MIN, 5_000, false); 5];
        let history = vec![6_000; 20];
        let ended_only = pool_wait_live_ms(true, &history, 0);
        assert_eq!(ended_only, 6_000);
        assert!(too_slow_waiting(&node, &gh, 150, ended_only).is_some());
        let live = pool_wait_live_ms(true, &history, 120 * MIN);
        assert_eq!(live, 120 * MIN);
        assert_eq!(too_slow_waiting(&node, &gh, 150, live), None);
        let (kept, said) = without_slow_waiting(
            vec![room("marmot")],
            "clippy",
            &gh,
            &|_| node.clone(),
            150,
            live,
        );
        assert_eq!((kept.len(), said.len()), (1, 0));
    }

    #[test]
    fn an_idle_pool_counts_no_open_wait() {
        assert_eq!(pool_wait_live_ms(false, &[6_000], 120 * MIN), 0);
        assert_eq!(pool_wait_live_ms(false, &[], 0), 0);
        // A busy pool whose longest ended wait is longer than the open one keeps the median.
        assert_eq!(pool_wait_live_ms(true, &[10 * MIN; 3], MIN), 10 * MIN);
    }

    #[test]
    fn only_a_whole_suite_run_is_a_sample() {
        assert!(is_whole(
            "cargo test --workspace",
            "cargo test --workspace",
            false
        ));
        assert!(!is_whole(
            "cargo test --workspace",
            "cargo test -p a",
            false
        ));
        assert!(!is_whole(
            "cargo test --workspace",
            "cargo test --workspace",
            true
        ));
        assert!(!is_whole("", "", false));
    }

    #[test]
    fn two_limit_hits_in_a_row_make_a_streak_and_a_green_between_resets_it() {
        assert!(!limit_streak(&[s(1, 0, true)]));
        assert!(limit_streak(&[s(1, 0, true), s(1, 0, true)]));
        assert!(!limit_streak(&[
            s(1, 0, false),
            s(1, 0, true),
            s(1, 0, true)
        ]));
        assert!(!limit_streak(&[
            s(1, 0, true),
            s(1, 0, false),
            s(1, 0, true)
        ]));
    }

    fn room(nid: &str) -> crate::place::NodeRoom {
        crate::place::NodeRoom {
            nid: nid.into(),
            name: nid.into(),
            free: 2,
            warm: false,
            die_c: None,
        }
    }

    /// Place a run whose node has `node` as history and GitHub `gh`: the filter, then the
    /// decision, as `facts_for` does.
    fn placed(node: Vec<Sample>, gh: Vec<Sample>, mode: crate::place::Mode) -> crate::place::Place {
        let (kept, said) = without_slow(
            vec![room("marmot")],
            "cargo-build",
            &gh,
            &|_| node.clone(),
            150,
        );
        // A Linux host, the OS of the plain facts' `ubuntu-latest` runner: the test is about
        // node timings, not the OS rule, and gives the same answer on any machine.
        let f = crate::place::Facts {
            nodes: kept,
            slow_notes: said,
            host_os: crate::nodes::Os::Linux,
            ..crate::place::Facts::plain(mode)
        };
        crate::place::decide(&f)
    }

    #[test]
    fn a_run_goes_to_github_when_the_node_is_much_slower_and_says_why() {
        use crate::place::{Mode, Place};
        let slow = vec![s(28 * MIN, 0, false); 10];
        let gh = vec![s(3 * MIN, 0, false); 5];
        for mode in [Mode::Remote, Mode::FavorRemote] {
            match placed(slow.clone(), gh.clone(), mode) {
                Place::GitHub { why, .. } => assert!(
                    why.contains("cargo-build takes 28 min on marmot (median of 10) and 3 min on GitHub: waiting for GitHub"),
                    "{why}"
                ),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn a_run_goes_to_a_node_with_no_history_or_as_fast_as_github() {
        use crate::place::{Mode, Place};
        let gh = vec![s(3 * MIN, 0, false); 5];
        for mode in [Mode::Remote, Mode::FavorRemote] {
            let p = placed(vec![], gh.clone(), mode);
            assert!(matches!(p, Place::Node { .. }), "{p:?}");
            let p = placed(vec![s(3 * MIN, 0, false); 4], gh.clone(), mode);
            assert!(matches!(p, Place::Node { .. }), "{p:?}");
        }
    }

    #[test]
    fn a_move_from_the_github_line_follows_the_same_three_cases() {
        let gh = vec![s(3 * MIN, 0, false); 5];
        let moves = |node: Vec<Sample>| {
            let (kept, _) = without_slow(vec![room("marmot")], "k", &gh, &|_| node.clone(), 150);
            crate::place::best_node(&kept).is_some()
        };
        assert!(!moves(vec![s(28 * MIN, 0, false); 10]));
        assert!(moves(vec![]));
        assert!(moves(vec![s(3 * MIN, 0, false); 3]));
    }

    #[test]
    fn prefer_github_holds_a_waiting_run_and_a_project_overrides_the_global_one() {
        use crate::config::Prefer::{Github, Nodes};
        assert!(holds_for_github(Github, true));
        assert!(!holds_for_github(Github, false));
        assert!(!holds_for_github(Nodes, true));
        assert_eq!(effective_prefer(Some(Nodes), Github), Nodes);
        assert_eq!(effective_prefer(Some(Github), Nodes), Github);
        assert_eq!(effective_prefer(None, Github), Github);
    }

    #[test]
    fn the_pickup_is_read_from_the_where_text() {
        assert_eq!(
            pickup_ms("ran on GitHub (ubuntu-latest), run u, picked up after 6 s"),
            6000
        );
        assert_eq!(pickup_ms("ran on GitHub (ubuntu-latest)"), 0);
    }
}
