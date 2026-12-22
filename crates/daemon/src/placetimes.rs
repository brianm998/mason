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
    /// How many tests the run picked; 0 for the whole suite or not known (#3010).
    pub picked: u64,
}

/// How much of the suite a run picked: runs are only compared within a band (#3010).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    /// A few hundred tests.
    Smoke,
    /// Some thousands.
    Narrowed,
    /// The whole suite or close to it, and every run whose pick is not known.
    Whole,
}

/// Picks up to this many tests are a smoke run.
pub const SMOKE_MAX: u64 = 300;
/// Picks up to this many tests are a narrowed run.
pub const NARROWED_MAX: u64 = 2000;
/// Runs a range needs: fewer say nothing.
pub const MIN_RUNS: usize = 3;

/// The band of a run that picked `picked` tests (0: whole or not known). Pure.
pub fn band_of(picked: u64) -> Band {
    match picked {
        0 => Band::Whole,
        n if n <= SMOKE_MAX => Band::Smoke,
        n if n <= NARROWED_MAX => Band::Narrowed,
        _ => Band::Whole,
    }
}

/// A typical-to-slow run time from runs of one pick band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub p50_ms: u64,
    pub p90_ms: u64,
    pub n: usize,
    /// The usual wait for a runner before it starts.
    pub wait_ms: u64,
}

/// The p50-p90 range of the runs in `band`, leaving out runs that hit their limit (their time is
/// the limit, not a run time). `None` when fewer than [`MIN_RUNS`] runs are left: no estimate
/// rather than a median of unlike runs. Pure.
pub fn range(runs: &[Sample], band: Band) -> Option<Range> {
    let like: Vec<&Sample> = runs
        .iter()
        .filter(|s| !s.hit && band_of(s.picked) == band)
        .collect();
    if like.len() < MIN_RUNS {
        return None;
    }
    let mut v: Vec<u64> = like.iter().map(|s| s.ms).collect();
    v.sort_unstable();
    let p90 = v[(v.len() * 9).div_ceil(10) - 1];
    Some(Range {
        p50_ms: v[v.len() / 2],
        p90_ms: p90,
        n: v.len(),
        wait_ms: median(like.iter().map(|s| s.wait_ms).collect()).unwrap_or(0),
    })
}

/// The number of tests a batch suite's scope text says it picked: "narrowed (172 of ~6000
/// tests): ..." gives 172; "whole: ..." gives 0; a narrowed scope with no count gives `None`.
pub fn picked_from_scope(scope: &str) -> Option<u64> {
    if !scope.starts_with("narrowed") {
        return Some(0);
    }
    scope
        .strip_prefix("narrowed (")?
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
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

/// How far a waiting run's expected finish must move before it is placed again, in percent of
/// the finish it was placed on (#3143).
pub const REPLACE_MARGIN_PCT: u64 = 25;

/// How long a request waits behind `ahead` others, each holding the host for `hold_ms`. Pure.
pub fn queue_wait_ms(ahead: u64, hold_ms: u64) -> u64 {
    ahead.saturating_mul(hold_ms)
}

/// GitHub's expected finish: the median run, the median pickup wait and the broker wait for
/// runner units now. `None` with no history. Pure.
pub fn github_finish_ms(github: &[Sample], pool_wait_ms: u64) -> Option<u64> {
    let run = median(github.iter().map(|s| s.ms).collect())?;
    let wait = median(github.iter().map(|s| s.wait_ms).collect())?;
    Some(run.saturating_add(wait).saturating_add(pool_wait_ms))
}

/// A node's expected finish: the median run plus `ahead` requests in front, each holding the
/// node for a median run. `None` with no history (the node is tried). Pure.
pub fn node_finish_ms(node: &[Sample], ahead: u64) -> Option<u64> {
    let run = median(node.iter().map(|s| s.ms).collect())?;
    Some(run.saturating_add(queue_wait_ms(ahead, run)))
}

/// Has the expected finish moved from `placed_ms` to `now_ms` by more than the margin? Pure.
pub fn estimate_moved(placed_ms: u64, now_ms: u64) -> bool {
    placed_ms.abs_diff(now_ms).saturating_mul(100) > placed_ms.saturating_mul(REPLACE_MARGIN_PCT)
}

/// The nodes of `rooms` that would finish `key` no earlier than GitHub, and the reason for each
/// one left out. A node with no history, or no GitHub history, stays. `ahead` gives the requests
/// in front of a run on a node. `enabled` false keeps every node. Pure.
pub fn without_later_finish(
    rooms: Vec<crate::place::NodeRoom>,
    key: &str,
    github: &[Sample],
    node_runs: &dyn Fn(&str) -> Vec<Sample>,
    ahead: &dyn Fn(&crate::place::NodeRoom) -> u64,
    pool_wait_ms: u64,
    enabled: bool,
) -> (Vec<crate::place::NodeRoom>, Vec<String>) {
    let mut said = Vec::new();
    let gh = github_finish_ms(github, pool_wait_ms);
    let kept = rooms
        .into_iter()
        .filter(|r| {
            if !enabled {
                return true;
            }
            let runs = node_runs(&r.nid);
            let (Some(n), Some(g)) = (node_finish_ms(&runs, ahead(r)), gh) else {
                return true;
            };
            if n <= g {
                return true;
            }
            let slow = Slow {
                node_ms: n,
                node_n: runs.len(),
                github_ms: median(github.iter().map(|s| s.ms).collect()).unwrap_or(g),
                github_wait_ms: g.saturating_sub(median(github.iter().map(|s| s.ms).collect()).unwrap_or(g)),
            };
            said.push(slow_text(key, &r.name, &slow));
            false
        })
        .collect();
    (kept, said)
}

/// What a host was carrying when a run started (#3144): GitHub runner units in use, and the
/// jobs the host itself held (a node's broker units).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Load {
    pub gha: u64,
    pub jobs: u64,
}

/// One finished run with the load it started under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadedSample {
    pub ms: u64,
    pub hit: bool,
    pub picked: u64,
    pub load: Load,
}

/// The load that counts for `host`: GitHub's units for GitHub, the node's jobs for a node.
fn load_of(host: &str, l: Load) -> u64 {
    if host == GITHUB {
        l.gha
    } else {
        l.jobs
    }
}

/// The run time on `host` at `load` (units or jobs in use at the start), fitted by least squares
/// to the runs of one band that did not hit their limit: `ms = a + b * load`, with `b` never
/// below 0. `None` when fewer than [`MIN_RUNS`] runs are like it. With no spread in the loads
/// seen the fit is the median. Pure.
pub fn fit_ms(host: &str, runs: &[LoadedSample], band: Band, load: u64) -> Option<u64> {
    let like: Vec<(f64, f64)> = runs
        .iter()
        .filter(|s| !s.hit && band_of(s.picked) == band)
        .map(|s| (load_of(host, s.load) as f64, s.ms as f64))
        .collect();
    if like.len() < MIN_RUNS {
        return None;
    }
    let n = like.len() as f64;
    let (mx, my) = (
        like.iter().map(|p| p.0).sum::<f64>() / n,
        like.iter().map(|p| p.1).sum::<f64>() / n,
    );
    let sxx: f64 = like.iter().map(|p| (p.0 - mx).powi(2)).sum();
    let sxy: f64 = like.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    if sxx <= f64::EPSILON {
        return median(like.iter().map(|p| p.1 as u64).collect());
    }
    let b = (sxy / sxx).max(0.0);
    Some((my + b * (load as f64 - mx)).max(0.0).round() as u64)
}

/// The expected run time for the load now, as samples [`without_later_finish`] can take: the
/// recorded ones when too few runs are like it, else the fitted time in place of each run's own.
/// Pure.
pub fn at_load(
    host: &str,
    loaded: &[LoadedSample],
    plain: Vec<Sample>,
    now: Load,
) -> Vec<Sample> {
    let Some(ms) = fit_ms(host, loaded, Band::Whole, load_of(host, now)) else {
        return plain;
    };
    plain
        .into_iter()
        .map(|s| Sample { ms, hit: false, ..s })
        .collect()
}

/// The load on the host now: GitHub units in use and the broker units a node holds. Zero for
/// what is not known.
pub fn load_now(d: &Daemon, host: &str) -> Load {
    Load {
        gha: u64::from(d.broker.used(mason_scheduler::GHA)),
        jobs: if host == GITHUB {
            0
        } else {
            u64::from(d.broker.used(&crate::nodes::resource(host)))
        },
    }
}

/// The runs of `key` on `host` in the window with the load each started under, newest first.
pub fn loaded_samples(d: &Daemon, project: &str, key: &str, host: &str) -> Vec<LoadedSample> {
    let since = now_ms().saturating_sub(WINDOW_MS);
    d.store
        .placement_loads(project, key, host, since)
        .unwrap_or_default()
        .into_iter()
        .map(|(ms, hit, picked, gha, jobs)| LoadedSample {
            ms,
            hit,
            picked,
            load: Load { gha, jobs },
        })
        .collect()
}

/// The runs of `host` with their run time moved to the load now ([`at_load`]).
pub fn samples_at_load(d: &Daemon, project: &str, key: &str, host: &str) -> Vec<Sample> {
    at_load(
        host,
        &loaded_samples(d, project, key, host),
        samples(d, project, key, host),
        load_now(d, host),
    )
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

fn to_samples(rows: Vec<(u64, u64, bool, u64, u64)>) -> Vec<Sample> {
    rows.into_iter()
        .map(|(ms, wait_ms, hit, at_ms, picked)| Sample {
            ms,
            wait_ms,
            hit,
            at_ms,
            picked,
        })
        .collect()
}

/// The runs of `key` of `project` on `host` in the last [`WINDOW_MS`], newest first.
pub fn samples(d: &Daemon, project: &str, key: &str, host: &str) -> Vec<Sample> {
    let since = now_ms().saturating_sub(WINDOW_MS);
    d.store
        .placement_runs(project, key, host, since)
        .map(to_samples)
        .unwrap_or_default()
}

/// The estimate for a run that picks `picked` tests (0: the whole suite) on `host`: a p50-p90
/// range from the runs of the same pick band, and the usual wait for a runner. `None` (no
/// estimate) when too few like runs are known; never a median of unlike runs (#3010).
pub(crate) fn estimate(
    d: &Daemon,
    project: &str,
    suite: &str,
    host: &str,
    name: &str,
    picked: Option<u64>,
) -> Option<String> {
    let runs = samples(d, project, suite, host);
    estimate_text(&runs, band_of(picked?), name)
}

/// The words of an estimate from `runs`, pure.
pub fn estimate_text(runs: &[Sample], band: Band, name: &str) -> Option<String> {
    let r = range(runs, band)?;
    let wait = if r.wait_ms >= 30_000 {
        format!(", runner wait ~{}", span(r.wait_ms))
    } else {
        String::new()
    };
    Some(format!(
        "~{} on {name} (p50-p90 {}-{}, {} runs{wait})",
        span(r.p50_ms),
        span(r.p50_ms).trim_end_matches(" min"),
        span(r.p90_ms),
        r.n
    ))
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
    record_loaded(d, project, key, host, node_name, ms, wait_ms, hit, load_now(d, host));
}

/// [`record`] with the load the run started under (#3144).
#[allow(clippy::too_many_arguments)]
pub fn record_loaded(
    d: &Daemon,
    project: &str,
    key: &str,
    host: &str,
    node_name: &str,
    ms: u64,
    wait_ms: u64,
    hit: bool,
    load: Load,
) {
    if key.is_empty() {
        return;
    }
    let now = now_ms();
    let _ = d
        .store
        .record_placement_time(project, key, host, ms, wait_ms, hit, now);
    let _ = d
        .store
        .record_placement_load(project, key, host, load.gha, load.jobs);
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
            picked: 0,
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
            ..Default::default()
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

    fn picked(ms: u64, picked: u64, hit: bool) -> Sample {
        Sample {
            picked,
            ..s(ms, 0, hit)
        }
    }

    #[test]
    fn cache_hits_and_smoke_runs_do_not_set_a_whole_runs_estimate() {
        let mut runs = vec![
            picked(2 * MIN, 172, false),
            picked(2 * MIN, 150, false),
            picked(2 * MIN, 200, false),
            // Cut off at its limit: the time is the limit.
            picked(60 * MIN, 0, true),
            picked(15 * MIN, 0, false),
            picked(20 * MIN, 0, false),
            picked(10 * MIN, 0, false),
        ];
        let whole = range(&runs, Band::Whole).expect("whole");
        assert_eq!((whole.p50_ms, whole.n), (15 * MIN, 3));
        let smoke = range(&runs, Band::Smoke).expect("smoke");
        assert_eq!((smoke.p50_ms, smoke.n), (2 * MIN, 3));
        // Too few like runs: no estimate.
        assert_eq!(range(&runs, Band::Narrowed), None);
        runs.truncate(3);
        assert_eq!(range(&runs, Band::Whole), None);
        assert_eq!(band_of(0), Band::Whole);
        assert_eq!(band_of(172), Band::Smoke);
        assert_eq!(band_of(1500), Band::Narrowed);
        assert_eq!(band_of(6000), Band::Whole);
    }

    #[test]
    fn the_estimate_is_a_range_from_runs_of_the_same_pick_band() {
        let mins = [15, 20, 10, 16, 22, 15, 31, 13, 24, 19];
        let runs: Vec<Sample> = mins
            .iter()
            .map(|m| Sample {
                wait_ms: 90_000,
                ..picked(m * MIN, 0, false)
            })
            .collect();
        let r = range(&runs, Band::Whole).expect("range");
        // Sorted: 10 13 15 15 16 19 20 22 24 31: p50 is the sixth, p90 the ninth.
        assert_eq!((r.p50_ms, r.p90_ms, r.n), (19 * MIN, 24 * MIN, 10));
        assert_eq!(
            estimate_text(&runs, Band::Whole, "GitHub").as_deref(),
            Some("~19 min on GitHub (p50-p90 19-24 min, 10 runs, runner wait ~2 min)")
        );
        assert_eq!(estimate_text(&runs, Band::Smoke, "GitHub"), None);
        assert_eq!(picked_from_scope("whole: all"), Some(0));
        assert_eq!(picked_from_scope("narrowed (172 of ~6000 tests): x"), Some(172));
        assert_eq!(picked_from_scope("narrowed (? of ~6000 tests): x"), None);
    }
}
