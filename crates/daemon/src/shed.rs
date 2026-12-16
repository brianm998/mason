// SPDX-License-Identifier: GPL-3.0-or-later

//! The heat shed: stop the work already running on this Mac while it overheats, and continue
//! it once the heat has passed.
//!
//! The thermal gate (`thermal.rs`, the broker) only keeps new work from starting. On the
//! owner's iMac Pro that was not enough: on 2026-12-01 the SMC power-limited the package from
//! 07:16 and from 07:24 while the suites already running carried on, and the T2 reset the Mac
//! at 07:18 and 07:40 (as on 2026-11-17, 11-18, 11-25 and 11-26). So while the package has been
//! power-limited for [`SHED_AFTER_MS`], or the die is over the gate's hard ceiling (its limit
//! plus 2 °C), every running local step host that is not an agent session has its process tree
//! stopped (SIGSTOP), and so do the commands of tasks' `mason run`s, but only a tree that is
//! making heat: one that used at least [`HEAVY_PERMILLE`] of a core since the last look. A tree
//! that mostly waits (a test sleeping on a timer, a step blocked on the network) goes on. A
//! power limit alone starts a hold only while the machine is busy ([`crate::thermal::loaded`]):
//! the SMC can keep the package power-limited for hours with the CPU quiet, and the machine runs
//! fine like that. A person's own `mason run` and the agents' sessions are left alone. Once neither has held for [`CLEAR_MS`], they are
//! continued (SIGCONT). One hold lasts at most [`MAX_HOLD_MS`]: if the heat outlasts it with
//! MASON's work stopped, the heat is not MASON's, and the work goes on, with no new hold for
//! [`REST_MS`].
//!
//! The time a host was held is written to its `paused` file, which its deadline timers add to
//! its limit (`mason_step_host::registry::paused_ms`). The stall watchers spare a held tree and
//! do not continue what the shed stopped ([`Shed::held_pids`]). What is held is also written to
//! `shed.held` in the data directory, and a daemon that starts continues whatever an earlier one
//! left held, so a restart in the middle of a hold never leaves work stopped for good.

use crate::daemon::{now_ms, Daemon};
use crate::hung::{read_ps, tree_of, Proc};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Power limiting must have lasted this long before running work is stopped. The gate holds
/// new work after 30 s; this gives the work already running a little longer.
pub const SHED_AFTER_MS: u64 = 60_000;
/// Stopped work is continued once the heat has been gone this long.
pub const CLEAR_MS: u64 = 120_000;
/// One hold lasts at most this long.
pub const MAX_HOLD_MS: u64 = 20 * 60_000;
/// After a hold that ran its full length, no new one for this long.
pub const REST_MS: u64 = 10 * 60_000;
/// How often the shed looks.
pub const EVERY: Duration = Duration::from_secs(5);
/// A tree is stopped for heat only when it used at least this much CPU since the last look, in
/// thousandths of one core: a whole core.
pub const HEAVY_PERMILLE: u64 = 1000;

/// Why the machine is too hot for the work running on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The package has been power-limited this many ms.
    Limited(u64),
    /// The die, in whole °C, is over this ceiling.
    Die { c: u32, ceiling: u32 },
}

impl Why {
    pub fn text(&self) -> String {
        match self {
            Why::Limited(ms) => format!("power limited for {} s", ms / 1000),
            Why::Die { c, ceiling } => format!("die {c} °C, over the {ceiling} °C ceiling"),
        }
    }
}

/// The reading that calls for stopping running work, if any. `max_c` is the gate's die limit
/// (0: the die is ignored); the ceiling is 2 °C over it, as for the self-update build. A power
/// limit counts only while the machine is `loaded` ([`crate::thermal::loaded`]).
pub fn why_hot(
    die_c: Option<f32>,
    limited_ms: Option<u64>,
    loaded: bool,
    max_c: u32,
) -> Option<Why> {
    if let Some(ms) = limited_ms.filter(|ms| loaded && *ms >= SHED_AFTER_MS) {
        return Some(Why::Limited(ms));
    }
    let ceiling = max_c + 2;
    die_c
        .filter(|c| max_c > 0 && *c > ceiling as f32)
        .map(|c| Why::Die {
            c: c.round() as u32,
            ceiling,
        })
}

/// What to do on this reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Nothing is held and nothing needs to be.
    Idle,
    /// Hold: stop what runs (again, for anything new). `since` is when the hold began.
    Hold { since: u64 },
    /// End the hold: continue everything. `timed_out` when it ran its full length.
    Release { timed_out: bool },
}

/// The shed's decisions over time. Pure: the caller gives the clock and the reading.
#[derive(Debug, Default)]
pub struct Decider {
    held_since: Option<u64>,
    clear_since: Option<u64>,
    rest_until: u64,
}

impl Decider {
    pub fn next(&mut self, now: u64, hot: Option<Why>) -> Decision {
        let Some(since) = self.held_since else {
            if hot.is_some() && now >= self.rest_until {
                self.held_since = Some(now);
                self.clear_since = None;
                return Decision::Hold { since: now };
            }
            return Decision::Idle;
        };
        if now.saturating_sub(since) >= MAX_HOLD_MS {
            self.held_since = None;
            self.rest_until = now + REST_MS;
            return Decision::Release { timed_out: true };
        }
        if hot.is_some() {
            self.clear_since = None;
            return Decision::Hold { since };
        }
        let clear = *self.clear_since.get_or_insert(now);
        if now.saturating_sub(clear) >= CLEAR_MS {
            self.held_since = None;
            return Decision::Release { timed_out: false };
        }
        Decision::Hold { since }
    }
}

/// One process tree to hold: a step host's command (`dir` is the host's directory, whose
/// `paused` file records the time held) or the command a task's `mason run` started (`dir`
/// `None`; the `mason run` process itself keeps running, to keep its lease).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub root: u32,
    pub dir: Option<PathBuf>,
    pub keep_root: bool,
}

/// The processes of `t` to stop now: its tree, less its root when that is kept, less what is
/// already stopped (stopped by someone else, or by us on an earlier reading). Pure.
pub fn to_stop(procs: &[Proc], t: &Target, own: u32) -> Vec<u32> {
    tree_of(procs, t.root)
        .into_iter()
        .filter(|p| !(t.keep_root && p.pid == t.root))
        .filter(|p| p.pid > 1 && p.pid != own && !p.stopped)
        .map(|p| p.pid)
        .collect()
}

/// The CPU `t`'s tree used since the last look, in thousandths of a core: `prev` is each
/// process's CPU time then, `elapsed_ms` the time since. A process new since then counts all its
/// CPU time; a tree already stopped uses none. `None` without an earlier look. Pure.
pub fn tree_permille(
    procs: &[Proc],
    prev: Option<&BTreeMap<u32, u64>>,
    root: u32,
    elapsed_ms: u64,
) -> Option<u64> {
    let prev = prev?;
    if elapsed_ms == 0 {
        return None;
    }
    let used: u64 = tree_of(procs, root)
        .iter()
        .map(|p| {
            p.cpu_ms
                .saturating_sub(prev.get(&p.pid).copied().unwrap_or(0))
        })
        .sum();
    Some(used * 1000 / elapsed_ms)
}

/// A process the shed stopped: its start time, so a reused pid is never continued.
#[derive(Clone, Debug)]
struct Held {
    start: Option<String>,
}

/// A host held: when its hold began here, and what its `paused` file read then.
#[derive(Clone, Debug)]
struct HostHold {
    since: u64,
    base: u64,
}

/// A hold in force: why it began, and when (`at`: the time of day, for the alert).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub since: u64,
    pub at: String,
    pub why: String,
}

#[derive(Default)]
struct Inner {
    decider: Decider,
    held: BTreeMap<u32, Held>,
    hosts: BTreeMap<PathBuf, HostHold>,
    /// While a hold is on: what began it, and when.
    status: Option<Status>,
    /// The last look: when, and each process's CPU time then.
    last: Option<(u64, BTreeMap<u32, u64>)>,
}

/// The shed's state, shared with the stall watchers and the alerts.
#[derive(Default)]
pub struct Shed {
    inner: Mutex<Inner>,
}

impl Shed {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The processes the shed holds stopped now.
    pub fn held_pids(&self) -> HashSet<u32> {
        self.lock().held.keys().copied().collect()
    }

    /// Mark `pid` held, as if the shed had stopped it. For tests of what reads
    /// [`Shed::held_pids`]; nothing is signalled.
    #[doc(hidden)]
    pub fn hold_for_test(&self, pid: u32) {
        self.lock().held.insert(pid, Held { start: None });
    }

    /// Forget every hold made with [`Shed::hold_for_test`].
    #[doc(hidden)]
    pub fn release_for_test(&self) {
        self.lock().held.clear();
    }

    /// The hold in force, if any.
    pub fn status(&self) -> Option<Status> {
        self.lock().status.clone()
    }
}

fn held_file(d: &Daemon) -> PathBuf {
    d.cfg.data_dir.join("shed.held")
}

/// `pid start` lines.
fn write_held(path: &Path, held: &BTreeMap<u32, Held>) {
    if held.is_empty() {
        let _ = std::fs::remove_file(path);
        return;
    }
    let body: String = held
        .iter()
        .map(|(p, h)| format!("{p} {}\n", h.start.as_deref().unwrap_or("")))
        .collect();
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, body).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// `(pid, start)` from a `shed.held` file. Pure.
pub fn parse_held(text: &str) -> Vec<(u32, String)> {
    text.lines()
        .filter_map(|l| {
            let (p, s) = l.split_once(' ').unwrap_or((l, ""));
            Some((p.trim().parse().ok()?, s.trim().to_string()))
        })
        .filter(|(p, _)| *p > 1)
        .collect()
}

#[cfg(unix)]
fn signal(pid: u32, sig: mason_platform::process::Signal) -> bool {
    mason_platform::process::signal_process(pid, sig).is_ok()
}

#[cfg(not(unix))]
fn signal(_pid: u32, _sig: mason_platform::process::Signal) -> bool {
    false
}

/// Continue a process the shed stopped, unless its pid now belongs to another process.
fn cont_if_same(pid: u32, start: Option<&str>) -> bool {
    let now = mason_step_host::registry::proc_start(pid);
    let same = match (start.filter(|s| !s.is_empty()), now.as_deref()) {
        (Some(a), Some(b)) => a == b,
        (None, Some(_)) => true,
        (_, None) => false,
    };
    same && signal(pid, mason_platform::process::Signal::Cont)
}

/// Continue whatever an earlier daemon left held (it ended in the middle of a hold).
pub fn recover(d: &Daemon) {
    let path = held_file(d);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let n = parse_held(&text)
        .iter()
        .filter(|(p, s)| cont_if_same(*p, Some(s)))
        .count();
    if n > 0 {
        tracing::warn!("continued {n} process(es) an earlier daemon had stopped for heat");
    }
    let _ = std::fs::remove_file(path);
}

/// What runs here that a hold stops.
fn targets(d: &Daemon) -> Vec<Target> {
    let reg = mason_step_host::registry::Registry::new(d.cfg.hosts_dir());
    let mut out: Vec<Target> = reg
        .scan()
        .unwrap_or_default()
        .into_iter()
        .filter(|h| h.state == mason_step_host::registry::HostState::Running)
        .filter(|h| !crate::hung::is_agent_host(&h.info.id))
        .filter(|h| h.info.child_pid > 1)
        .map(|h| Target {
            root: h.info.child_pid,
            dir: Some(h.info.dir.clone()),
            keep_root: false,
        })
        .collect();
    let own = std::process::id();
    out.extend(
        d.broker
            .compile_holders()
            .into_iter()
            .filter(|h| !h.interactive && h.task.is_some() && h.pid > 1 && h.pid != own)
            .map(|h| Target {
                root: h.pid,
                dir: None,
                keep_root: true,
            }),
    );
    out
}

/// Add the time held so far to each host's `paused` file.
fn record_hosts(hosts: &BTreeMap<PathBuf, HostHold>, now: u64) {
    for (dir, h) in hosts {
        let _ =
            mason_step_host::registry::write_paused_ms(dir, h.base + now.saturating_sub(h.since));
    }
}

/// A target and the processes to stop in it, each with its start time.
type Planned = (Target, Vec<(u32, Option<String>)>);

/// One reading: decide, then stop or continue.
pub fn tick(d: &Daemon, shed: &Shed, now: u64) {
    let (die, limited_ms, _) = d.broker.thermal_smc();
    // Read before taking the shed's lock: the broker's lock is never taken under it.
    let busy = d.broker.cpu_busy_pct();
    // Phase 1, under the shed's lock: the decision. Nothing slow runs here.
    let (decision, was, last) = {
        let mut st = shed.lock();
        // Once work is stopped the machine goes quiet; that must not end the hold by itself.
        let loaded = crate::thermal::loaded(busy, !st.held.is_empty());
        let hot = why_hot(die, limited_ms, loaded, d.broker.thermal_max_c());
        let was = st.status.is_some();
        let last = st.last.take();
        ((st.decider.next(now, hot), hot), was, last)
    };
    // Phase 2, no lock: `ps`, the broker's lock-file probes, process start times.
    let procs = read_ps();
    let mut plan: Vec<Planned> = vec![];
    if matches!(decision.0, Decision::Hold { .. }) {
        let own = std::process::id();
        for t in targets(d) {
            // Only a tree making heat; one that mostly waits goes on.
            let rate = last.as_ref().and_then(|(at, prev)| {
                tree_permille(&procs, Some(prev), t.root, now.saturating_sub(*at))
            });
            if rate.is_none_or(|r| r < HEAVY_PERMILLE) {
                continue;
            }
            let pids = to_stop(&procs, &t, own);
            if pids.is_empty() {
                continue;
            }
            let pids = pids
                .into_iter()
                .map(|p| (p, mason_step_host::registry::proc_start(p)))
                .collect();
            plan.push((t, pids));
        }
    }
    // Phase 3, under the lock again: record and signal.
    let mut st = shed.lock();
    st.last = Some((now, procs.iter().map(|p| (p.pid, p.cpu_ms)).collect()));
    let (decision, hot) = decision;
    match decision {
        Decision::Idle => {}
        Decision::Hold { since } => {
            if st.status.is_none() {
                let why = hot.map_or_else(|| "heat".to_string(), |w| w.text());
                tracing::warn!("too hot ({why}): stopping the work running here");
                st.status = Some(Status {
                    since,
                    at: mason_step_host::registry::clock(since),
                    why,
                });
            }
            for (t, pids) in plan {
                if let Some(dir) = &t.dir {
                    st.hosts.entry(dir.clone()).or_insert_with(|| HostHold {
                        since: now,
                        base: mason_step_host::registry::paused_ms(dir),
                    });
                }
                for (pid, start) in pids {
                    if signal(pid, mason_platform::process::Signal::Stop) {
                        st.held.insert(pid, Held { start });
                    }
                }
            }
            // A process that ended while held is no longer ours to continue.
            let live: HashSet<u32> = procs.iter().map(|p| p.pid).collect();
            st.held.retain(|p, _| live.contains(p));
            st.hosts.retain(|dir, _| dir.join("host.kv").exists());
            record_hosts(&st.hosts, now);
            write_held(&held_file(d), &st.held);
        }
        Decision::Release { timed_out } => {
            record_hosts(&st.hosts, now);
            let held = std::mem::take(&mut st.held);
            let n = held
                .iter()
                .filter(|(p, h)| cont_if_same(**p, h.start.as_deref()))
                .count();
            st.hosts.clear();
            st.status = None;
            write_held(&held_file(d), &st.held);
            if timed_out {
                tracing::warn!(
                    "still hot after {} min with the work here stopped; continuing {n} \
                     process(es) (the heat is not only MASON's)",
                    MAX_HOLD_MS / 60_000
                );
            } else {
                tracing::info!("cooled down; continuing {n} process(es)");
            }
        }
    }
    let changed = was != st.status.is_some();
    let holding = !st.held.is_empty();
    drop(st);
    d.broker.set_shed_holding(holding);
    // The alert came or went: wake the sockets.
    if changed {
        d.poke();
    }
}

/// Start the shed: continue what an earlier daemon left held, then look every [`EVERY`].
pub fn spawn(d: &Arc<Daemon>) {
    recover(d);
    crate::bg::spawn_loop(d, "heat-shed", move |weak| {
        crate::bg::sleep(EVERY);
        let Some(d) = weak.upgrade() else {
            return false;
        };
        tick(&d, &d.shed, now_ms());
        true
    });
}

/// The alert while a hold is on.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    d.shed
        .status()
        .map(|s| {
            (
                "heat_shed".to_string(),
                "paused".to_string(),
                format!(
                    "Work running on this Mac is stopped for heat ({}) since {}; it continues \
                     once the Mac has cooled",
                    s.why, s.at
                ),
            )
        })
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;

    #[test]
    fn work_is_held_only_after_a_minute_of_power_limiting_or_over_the_ceiling() {
        assert_eq!(why_hot(Some(80.0), Some(30_000), true, 90), None);
        assert_eq!(
            why_hot(Some(80.0), Some(SHED_AFTER_MS), true, 90),
            Some(Why::Limited(SHED_AFTER_MS))
        );
        assert_eq!(why_hot(Some(92.0), None, true, 90), None, "at the ceiling");
        assert_eq!(
            why_hot(Some(92.6), None, true, 90),
            Some(Why::Die { c: 93, ceiling: 92 })
        );
        assert_eq!(why_hot(Some(120.0), None, true, 0), None, "die limit off");
        assert_eq!(why_hot(None, None, true, 90), None);
    }

    #[test]
    fn a_power_limit_with_the_cpu_quiet_stops_nothing_but_a_hot_die_does() {
        let quiet = crate::thermal::loaded(Some(5), false);
        assert!(!quiet);
        assert_eq!(why_hot(Some(77.0), Some(60 * MIN), quiet, 90), None);
        assert_eq!(
            why_hot(Some(93.0), Some(60 * MIN), quiet, 90),
            Some(Why::Die { c: 93, ceiling: 92 })
        );
        let busy = crate::thermal::loaded(Some(crate::thermal::HEAT_BUSY_PCT), false);
        assert_eq!(
            why_hot(Some(77.0), Some(SHED_AFTER_MS), busy, 90),
            Some(Why::Limited(SHED_AFTER_MS))
        );
        // Quiet because the shed stopped the heat: the limit still counts.
        let holding = crate::thermal::loaded(Some(5), true);
        assert_eq!(
            why_hot(Some(77.0), Some(SHED_AFTER_MS), holding, 90),
            Some(Why::Limited(SHED_AFTER_MS))
        );
        assert!(crate::thermal::loaded(None, false), "no reading: as before");
    }

    fn pc(pid: u32, ppid: u32, cpu_ms: u64) -> Proc {
        Proc {
            pid,
            ppid,
            pgid: pid,
            cpu_ms,
            stopped: false,
        }
    }

    #[test]
    fn only_a_tree_burning_a_core_counts_as_heavy() {
        // 10 -> 11, 12; 20 alone. Five seconds pass.
        let prev: BTreeMap<u32, u64> = [(10, 0), (11, 1_000), (20, 500)].into_iter().collect();
        let procs = [
            pc(10, 1, 100),
            pc(11, 10, 5_000),
            pc(12, 11, 2_000), // new since the last look: all of it counts
            pc(20, 1, 600),
        ];
        // 100 + 4000 + 2000 ms in 5 s: 1.22 cores.
        assert_eq!(tree_permille(&procs, Some(&prev), 10, 5_000), Some(1_220));
        // 100 ms in 5 s: a waiting test.
        assert_eq!(tree_permille(&procs, Some(&prev), 20, 5_000), Some(20));
        assert!(tree_permille(&procs, Some(&prev), 20, 5_000).unwrap() < HEAVY_PERMILLE);
        assert_eq!(
            tree_permille(&procs, None, 10, 5_000),
            None,
            "no earlier look"
        );
        assert_eq!(
            tree_permille(&procs, Some(&prev), 99, 5_000),
            Some(0),
            "gone"
        );
    }

    #[test]
    fn a_hold_starts_with_the_heat_and_ends_two_minutes_after_it() {
        let hot = Some(Why::Limited(SHED_AFTER_MS));
        let mut d = Decider::default();
        assert_eq!(d.next(0, None), Decision::Idle);
        assert_eq!(d.next(5_000, hot), Decision::Hold { since: 5_000 });
        assert_eq!(d.next(10_000, hot), Decision::Hold { since: 5_000 });
        // Cool from 15 s; hot again at 60 s starts the clear time over.
        assert_eq!(d.next(15_000, None), Decision::Hold { since: 5_000 });
        assert_eq!(d.next(60_000, hot), Decision::Hold { since: 5_000 });
        assert_eq!(d.next(65_000, None), Decision::Hold { since: 5_000 });
        assert_eq!(
            d.next(65_000 + CLEAR_MS - 1, None),
            Decision::Hold { since: 5_000 }
        );
        assert_eq!(
            d.next(65_000 + CLEAR_MS, None),
            Decision::Release { timed_out: false }
        );
        assert_eq!(d.next(65_000 + CLEAR_MS + 5_000, None), Decision::Idle);
        // A new episode holds again at once.
        assert_eq!(d.next(10 * MIN, hot), Decision::Hold { since: 10 * MIN });
    }

    #[test]
    fn a_hold_ends_after_twenty_minutes_and_then_rests_ten() {
        let hot = Some(Why::Die { c: 99, ceiling: 92 });
        let mut d = Decider::default();
        assert_eq!(d.next(0, hot), Decision::Hold { since: 0 });
        assert_eq!(d.next(MAX_HOLD_MS - 1, hot), Decision::Hold { since: 0 });
        assert_eq!(
            d.next(MAX_HOLD_MS, hot),
            Decision::Release { timed_out: true }
        );
        assert_eq!(d.next(MAX_HOLD_MS + MIN, hot), Decision::Idle);
        assert_eq!(d.next(MAX_HOLD_MS + REST_MS - 1, hot), Decision::Idle);
        assert_eq!(
            d.next(MAX_HOLD_MS + REST_MS, hot),
            Decision::Hold {
                since: MAX_HOLD_MS + REST_MS
            }
        );
    }

    fn p(pid: u32, ppid: u32, stopped: bool) -> Proc {
        Proc {
            pid,
            ppid,
            pgid: pid,
            cpu_ms: 0,
            stopped,
        }
    }

    #[test]
    fn a_tree_is_stopped_whole_but_a_mason_run_keeps_its_own_process() {
        let procs = [
            p(10, 1, false),
            p(11, 10, false),
            p(12, 11, false),
            p(13, 11, true),
            p(99, 1, false),
        ];
        let host = Target {
            root: 10,
            dir: None,
            keep_root: false,
        };
        assert_eq!(
            to_stop(&procs, &host, 99),
            vec![10, 11, 12],
            "13 was already stopped"
        );
        let run = Target {
            keep_root: true,
            ..host.clone()
        };
        assert_eq!(to_stop(&procs, &run, 99), vec![11, 12]);
        // Never the daemon itself.
        assert_eq!(to_stop(&procs, &host, 11), vec![10, 12]);
        let gone = Target { root: 50, ..host };
        assert!(to_stop(&procs, &gone, 99).is_empty());
    }

    #[test]
    fn the_held_file_round_trips_and_skips_what_is_not_a_process() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("shed.held");
        let mut held = BTreeMap::new();
        held.insert(
            42,
            Held {
                start: Some("Tue Dec  1 07:30:01 2026".into()),
            },
        );
        held.insert(43, Held { start: None });
        write_held(&f, &held);
        let text = std::fs::read_to_string(&f).unwrap();
        assert_eq!(
            parse_held(&text),
            vec![
                (42, "Tue Dec  1 07:30:01 2026".to_string()),
                (43, String::new())
            ]
        );
        assert_eq!(
            parse_held("1 x\nnot a pid\n0\n7\n"),
            vec![(7, String::new())]
        );
        write_held(&f, &BTreeMap::new());
        assert!(!f.exists(), "an empty hold leaves no file");
    }

    #[cfg(unix)]
    #[test]
    fn a_stopped_process_is_continued_and_a_reused_pid_is_not() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        let start = mason_step_host::registry::proc_start(pid);
        assert!(start.is_some());
        assert!(signal(pid, mason_platform::process::Signal::Stop));
        assert!(!cont_if_same(pid, Some("Mon Jan  1 00:00:00 2001")));
        assert!(cont_if_same(pid, start.as_deref()));
        let _ = child.kill();
        let _ = child.wait();
        assert!(!cont_if_same(pid, start.as_deref()), "gone");
    }
}
