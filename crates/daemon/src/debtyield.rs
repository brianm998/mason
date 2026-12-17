// SPDX-License-Identifier: GPL-3.0-or-later

//! Debt runs give way to waiting work. A debt payment is owed work that runs behind every
//! task; when a check, a test step or a landing batch waits for runner units that running debt
//! runs hold, those runs are cancelled (newest first) until the waiting request can be served.
//! The debt stays open and is paid again later: a run stopped this way is no result.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::daemon::Daemon;

/// The pools whose units a waiting request can be blocked on.
const POOLS: [&str; 2] = [mason_scheduler::GHA, mason_scheduler::GHA_MACOS];

/// A waiting request of task work (not a debt's) for runner units.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiter {
    pub label: String,
    /// The units it asks of each runner pool.
    pub needs: BTreeMap<String, u32>,
    /// It is granted what is free, at least one unit of each pool.
    pub flex: bool,
}

/// A debt run out on GitHub, as the choice sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebtRun {
    pub key: String,
    pub units: BTreeMap<String, u32>,
    /// When it was pushed.
    pub started_ms: u64,
    /// Already told to stop: its units are on the way back and count as freed.
    pub yielding: bool,
}

/// Which debt runs to stop, and for which request: `(index into runs, request label)`.
///
/// For each pool, the first waiter (in rank order) that is blocked on it, that is, asks for
/// more than is free, sets the need. Runs already stopping count as freed. Of the others
/// that hold units of the pool, the newest are stopped until the rest of the need is covered.
/// If every debt run together could not cover it, none is stopped: the request waits for
/// other work and stopping debts would only lose their progress.
pub fn choose(
    waiters: &[Waiter],
    free: &BTreeMap<String, u32>,
    runs: &[DebtRun],
) -> Vec<(usize, String)> {
    let mut picked: Vec<(usize, String)> = vec![];
    let mut yielding: Vec<bool> = runs.iter().map(|r| r.yielding).collect();
    for pool in POOLS {
        let free = free.get(pool).copied().unwrap_or(0);
        let Some((w, need)) = waiters.iter().find_map(|w| {
            let n = w.needs.get(pool).copied().filter(|n| *n > 0)?;
            let n = if w.flex { 1 } else { n };
            (n > free).then_some((w, n))
        }) else {
            continue;
        };
        let held = |i: usize| runs[i].units.get(pool).copied().unwrap_or(0);
        let deficit = need - free;
        let coming: u32 = (0..runs.len()).filter(|i| yielding[*i]).map(held).sum();
        if coming >= deficit {
            continue;
        }
        let mut order: Vec<usize> = (0..runs.len())
            .filter(|i| !yielding[*i] && held(*i) > 0)
            .collect();
        let possible: u32 = order.iter().map(|i| held(*i)).sum();
        if coming + possible < deficit {
            continue;
        }
        // Newest first: the least progress lost.
        order.sort_by_key(|i| std::cmp::Reverse(runs[*i].started_ms));
        let mut have = coming;
        for i in order {
            if have >= deficit {
                break;
            }
            have += held(i);
            yielding[i] = true;
            picked.push((i, w.label.clone()));
        }
    }
    picked
}

/// Is a hold of this kind stopped for waiting work? Debt payments are; the coverage map's run
/// (`map`) is not: it saves more runner time than it uses, so stopping it costs more than it
/// frees.
pub fn yieldable(kind: &str) -> bool {
    kind == "debt"
}

/// One pass: stop the debt runs that waiting work is blocked on. Returns how many it stopped.
pub fn yield_debts(d: &Arc<Daemon>) -> usize {
    let (waiters, free) = d.broker.runner_waiters();
    if waiters.is_empty() {
        return 0;
    }
    let holds = crate::remote::running_holds(&crate::remote::holds_dir(&d.cfg.hosts_dir()));
    let debts: Vec<_> = holds.into_iter().filter(|h| yieldable(&h.kind)).collect();
    let runs: Vec<DebtRun> = debts
        .iter()
        .map(|h| DebtRun {
            key: h.key.clone(),
            units: h.units.clone(),
            started_ms: crate::remote::record_since(&h.record),
            yielding: crate::suites::yield_pending(&h.key),
        })
        .collect();
    let mut stopped = 0;
    for (i, to) in choose(&waiters, &free, &runs) {
        let h = &debts[i];
        tracing::info!(
            key = %h.key,
            to = %to,
            "stopping a debt run to let waiting work through: the debt stays open and is paid again behind task work"
        );
        // A run this daemon is waiting on stops through its own check; one adopted after a
        // restart has no waiter, so its GitHub run is cancelled here and its units freed.
        if !crate::suites::yield_run(&h.key, &to) {
            if crate::remote::cancel_record(d, &h.record, &format!("yield to {to}")) {
                d.broker.take_over_remote(&h.key);
            } else {
                continue;
            }
        }
        stopped += 1;
    }
    stopped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(n: u32) -> BTreeMap<String, u32> {
        BTreeMap::from([("gha".to_string(), n)])
    }
    fn waiter(label: &str, n: u32) -> Waiter {
        Waiter {
            label: label.into(),
            needs: units(n),
            flex: false,
        }
    }
    fn run(key: &str, n: u32, started_ms: u64) -> DebtRun {
        DebtRun {
            key: key.into(),
            units: units(n),
            started_ms,
            yielding: false,
        }
    }
    fn free(n: u32) -> BTreeMap<String, u32> {
        units(n)
    }
    fn keys(runs: &[DebtRun], p: &[(usize, String)]) -> Vec<String> {
        p.iter().map(|(i, _)| runs[*i].key.clone()).collect()
    }

    #[test]
    fn enough_debt_runs_are_stopped_newest_first() {
        let runs = [run("old", 4, 10), run("new", 4, 30), run("mid", 4, 20)];
        let p = choose(&[waiter("#1 check", 6)], &free(2), &runs);
        assert_eq!(keys(&runs, &p), ["new"]);
        assert_eq!(p[0].1, "#1 check");
        // A bigger need takes the next newest too, and no more.
        let p = choose(&[waiter("#1 check", 10)], &free(2), &runs);
        assert_eq!(keys(&runs, &p), ["new", "mid"]);
    }

    #[test]
    fn nothing_is_stopped_for_work_that_is_not_blocked() {
        let runs = [run("a", 4, 10)];
        assert!(choose(&[waiter("#1 check", 4)], &free(4), &runs).is_empty());
        assert!(choose(&[], &free(0), &runs).is_empty());
        // A flexible request is granted any free unit.
        let flex = Waiter {
            flex: true,
            ..waiter("#2 check", 8)
        };
        assert!(choose(std::slice::from_ref(&flex), &free(1), &runs).is_empty());
        assert_eq!(choose(&[flex], &free(0), &runs).len(), 1);
    }

    #[test]
    fn a_map_run_is_never_stopped_for_waiting_work() {
        let all = [("map", run("map", 10, 50)), ("debt", run("debt", 10, 10))];
        let runs: Vec<DebtRun> = all
            .into_iter()
            .filter(|(k, _)| yieldable(k))
            .map(|(_, r)| r)
            .collect();
        let p = choose(&[waiter("#1 check", 10)], &free(0), &runs);
        assert_eq!(keys(&runs, &p), ["debt"]);
        let only_map: Vec<DebtRun> = [("map", run("map", 10, 50))]
            .into_iter()
            .filter(|(k, _)| yieldable(k))
            .map(|(_, r)| r)
            .collect();
        assert!(choose(&[waiter("#1 check", 10)], &free(0), &only_map).is_empty());
    }

    #[test]
    fn nothing_is_stopped_when_the_debts_could_not_cover_the_need() {
        let runs = [run("a", 2, 10)];
        assert!(choose(&[waiter("#1 check", 8)], &free(1), &runs).is_empty());
    }

    #[test]
    fn runs_already_stopping_count_as_freed() {
        let mut stopping = run("gone", 4, 30);
        stopping.yielding = true;
        let runs = [run("a", 4, 10), stopping];
        assert!(choose(&[waiter("#1 check", 4)], &free(0), &runs).is_empty());
        let p = choose(&[waiter("#1 check", 8)], &free(0), &runs);
        assert_eq!(keys(&runs, &p), ["a"]);
    }

    #[test]
    fn a_run_without_units_of_the_pool_is_left_alone() {
        let mut other = run("macos-only", 0, 99);
        other.units = BTreeMap::from([("gha-macos".to_string(), 1)]);
        let runs = [other, run("a", 4, 10)];
        let p = choose(&[waiter("#1 check", 4)], &free(0), &runs);
        assert_eq!(keys(&runs, &p), ["a"]);
    }

    #[test]
    fn a_stopped_debt_stays_open_and_says_why_and_is_not_red() {
        let (guard, flag) = crate::suites::yield_test_register("debt9001", 9001);
        assert!(!crate::suites::yield_pending("debt9001-u-exit-scripts"));
        assert!(crate::suites::yield_run(
            "debt9001-u-exit-scripts",
            "#7 check"
        ));
        assert!(flag.load(std::sync::atomic::Ordering::SeqCst));
        assert!(crate::suites::yield_pending("debt9001-u-exit-scripts"));
        // Another debt's run is not touched, and no payment owns an unknown run.
        assert!(!crate::suites::yield_run("debt9002-u-x", "#7 check"));
        let mut row = mason_store::DebtRow {
            id: 9001,
            task: 5,
            project: "mason".into(),
            scope: "suite:exit-scripts".into(),
            status: "open".into(),
            landed: "abc".into(),
            ..Default::default()
        };
        let (state, why) = crate::views::debt_state(&row, false, true);
        assert_eq!(state, "queued for a runner");
        assert!(why.contains("stopped to let waiting work through"), "{why}");
        assert!(
            why.contains("#7 check") && why.contains("paid again"),
            "{why}"
        );
        // Not a failed attempt: nothing was tried, nothing is red.
        assert_eq!(
            (row.attempts, row.tried_at, row.last_result.as_str()),
            (0, 0, "")
        );
        assert_eq!(row.status, "open");
        row.attempts = 0;
        // A new run of the debt clears the note.
        drop(guard);
        let (_again, _) = crate::suites::yield_test_register("debt9001", 9001);
        assert!(crate::suites::debt_yielded(9001).is_none());
    }

    #[test]
    fn a_macos_request_stops_a_run_that_holds_macos_units() {
        let mac = |n: u32| BTreeMap::from([("gha".to_string(), n), ("gha-macos".to_string(), 1)]);
        let mut a = run("mac", 2, 10);
        a.units = mac(2);
        let runs = [run("linux", 4, 50), a];
        let w = Waiter {
            label: "#3 check".into(),
            needs: mac(1),
            flex: false,
        };
        let free = BTreeMap::from([("gha".to_string(), 3), ("gha-macos".to_string(), 0)]);
        let p = choose(&[w], &free, &runs);
        assert_eq!(keys(&runs, &p), ["mac"]);
    }
}
