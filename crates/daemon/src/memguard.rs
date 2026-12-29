// SPDX-License-Identifier: GPL-3.0-or-later

//! The memory guard of the whole machine. Each step's host stops a process that uses more than
//! one process may (`mason_step_host::memory`); this is for what gets past that: several large
//! processes at once, or a limit that was set too high. While the machine runs low no new step
//! starts, and when it runs out the largest process of any step is ended, one at a time.
//!
//! It also collects what was stopped, by itself or by a host, so that the owner is told of a
//! program that ran wild even where the pipeline carried on.

use crate::daemon::{now_ms, Daemon};
use mason_platform::memory::Machine;
use mason_platform::process::{ProcEntry, Signal};
use mason_step_host::memory::{self, Level, Reader, Stop, Why};
use mason_step_host::registry::{HostState, Registry};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(1);

/// So many readings in a row must say that the machine is running out before a process is
/// ended: one alone may have caught the moment in which a large process was exiting.
const READINGS: u32 = 2;

/// The hosts' records are looked through for new stops once in so many readings.
const COLLECT_EVERY: u64 = 10;

/// How long a stop stays among the things that need the owner.
const SHOWN_MS: u64 = 60 * 60 * 1000;

/// What one reading asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Action {
    /// Hold new steps: the memory free and the floor it is under, in MB.
    pub hold: Option<(u64, u64)>,
    /// End the largest process of any step.
    pub end_one: bool,
}

/// Counts the readings that say the machine is running out.
#[derive(Debug, Default)]
pub struct Decider {
    critical: u32,
}

impl Decider {
    pub fn next(&mut self, m: &Machine) -> Action {
        let level = memory::level(m);
        self.critical = match level {
            Level::Critical => self.critical + 1,
            _ => 0,
        };
        let end_one = self.critical >= READINGS;
        if end_one {
            // The next one is ended only if as many readings after this one say so again.
            self.critical = 0;
        }
        // The floor that was passed: compressed memory counts only under a quarter free.
        let floor = match m.total_mb / 16 {
            f if m.available_mb < f => f,
            _ => m.total_mb / 4,
        };
        Action {
            hold: (level > Level::Fine).then_some((m.available_mb, floor)),
            end_one,
        }
    }
}

/// A running step, as the guard looks at it.
#[derive(Clone, Debug)]
pub struct Running {
    pub dir: PathBuf,
    pub root: u32,
    /// An agent's session: only the process is ended, not the session.
    pub agent: bool,
    /// The step's process tree as its host last wrote it.
    pub tree: Vec<ProcEntry>,
}

/// The step with the largest process, that process and its size in MB. Nothing when even that
/// one is under a 64th of the machine: then the steps are not what fills it, and ending them
/// would lose work for nothing.
pub fn victim<'a>(
    r: &Reader,
    steps: &'a [Running],
    total_mb: u64,
) -> Option<(&'a Running, u32, u64)> {
    steps
        .iter()
        .filter_map(|s| memory::largest(r, s.root, &s.tree).map(|(pid, mb)| (s, pid, mb)))
        .max_by_key(|(_, _, mb)| *mb)
        .filter(|(_, _, mb)| *mb >= (total_mb / 64).max(1))
}

/// End `pid` of the step `s`: recorded first, so the step's result is not read as a failure.
/// [`tick`] then has the host of a step that is no agent's session end the rest of it.
pub fn end(s: &Running, pid: u32, used_mb: u64, m: &Machine) -> Stop {
    let _ = mason_platform::process::signal_process(pid, Signal::Stop);
    let why = Why::Machine {
        free_mb: m.available_mb,
        compressed_mb: m.compressed_mb,
    };
    let stop = Stop::new(why, pid, used_mb, &s.dir, !s.agent);
    // A stop its own host has just recorded stands.
    if Stop::of_step(&s.dir).is_none() {
        let _ = stop.write(&s.dir);
    }
    memory::kill_tree(pid);
    stop
}

/// What the guard knows, for the alerts.
#[derive(Default)]
pub struct Memguard {
    st: Mutex<St>,
}

#[derive(Default)]
struct St {
    /// While new steps are held: the memory free and compressed, in MB.
    low: Option<(u64, u64)>,
    /// The last stop of each host directory, for [`SHOWN_MS`], and how often it was stopped.
    stops: BTreeMap<PathBuf, (Stop, u32)>,
}

impl Memguard {
    fn lock(&self) -> std::sync::MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Take in the stops recorded under `roots`, and forget the old ones.
    pub fn collect(&self, roots: &[PathBuf], now: u64) {
        let fresh = |s: &Stop| now.saturating_sub(s.at_ms) < SHOWN_MS;
        let found: Vec<(PathBuf, Stop, u32)> = roots
            .iter()
            .filter_map(|r| std::fs::read_dir(r).ok())
            .flat_map(|d| d.flatten())
            .map(|e| e.path())
            .filter_map(|p| Stop::read(&p).map(|s| (p, s)))
            .filter(|(_, s)| fresh(s))
            .map(|(p, s)| {
                let noted = noted_stops(&p);
                (p, s, noted)
            })
            .collect();
        let mut st = self.lock();
        st.stops.retain(|_, (s, _)| fresh(s));
        for (dir, s, noted) in found {
            let seen = st.stops.get(&dir);
            let mut times = seen.map_or(0, |(_, n)| *n);
            if seen.map(|(last, _)| last) != Some(&s) {
                tracing::warn!(host = %dir.display(), "{}", s.text());
                times += 1;
            }
            // The host notes each of its stops, also those between two readings here.
            st.stops.insert(dir, (s, times.max(noted)));
        }
    }

    /// Key, kind and text. The kind has a route that makes noise, and the key a banner.
    fn alerts(&self) -> Vec<(String, String, String)> {
        let st = self.lock();
        let gb = |mb: u64| format!("{:.1} GB", mb as f64 / 1024.0);
        let low = st.low.map(|(free, compressed)| {
            (
                "memory_low".to_string(),
                "environment".to_string(),
                format!(
                    "This machine is running out of memory ({} free, {} compressed): no new \
                     step starts until it has room again",
                    gb(free),
                    gb(compressed)
                ),
            )
        });
        // One alert for each step's host, whose key stays: a further stop changes the text
        // only, so it is not announced again and an acknowledgement holds.
        let stops = st.stops.iter().map(|(dir, (s, times))| {
            let id = name_of(dir);
            let mut text = s.text();
            if *times > 1 {
                if let Some((mark, last)) = text.split_once(": ") {
                    text = format!("{mark} {times} times, last: {last}");
                }
            }
            (
                format!("memory_stop:{id}"),
                "environment".to_string(),
                format!("{id}: {text}"),
            )
        });
        low.into_iter().chain(stops).collect()
    }
}

fn name_of(dir: &Path) -> String {
    dir.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// How many stops at the memory limit the host in `dir` has written down, one line each
/// (`mason_step_host::registry::note_stop`).
fn noted_stops(dir: &Path) -> u32 {
    let text = std::fs::read_to_string(dir.join("stops")).unwrap_or_default();
    let ours = |l: &&str| {
        l.split_once(' ')
            .is_some_and(|(_, rest)| rest.starts_with("memory limit: "))
    };
    text.lines().filter(ours).count() as u32
}

/// Where the hosts of this machine's steps are: the coordinator's, and a node's jobs.
fn roots(d: &Daemon) -> Vec<PathBuf> {
    vec![
        d.cfg.hosts_dir(),
        crate::node_run::hosts_root(&d.cfg.data_dir),
    ]
}

/// The steps running under `roots`.
pub fn running(roots: &[PathBuf]) -> Vec<Running> {
    roots
        .iter()
        .flat_map(|r| Registry::new(r).scan().unwrap_or_default())
        .filter(|h| h.state == HostState::Running && h.info.child_pid > 1)
        .map(|h| Running {
            root: h.info.child_pid,
            agent: h.info.agent,
            tree: mason_step_host::registry::read_tree(&h.info.dir),
            dir: h.info.dir,
        })
        .collect()
}

/// One reading of the machine: hold or free the new steps, and end a process if it must be.
pub fn tick(d: &Arc<Daemon>, decider: &mut Decider, m: &Machine, reader: &Reader) {
    let action = decider.next(m);
    d.broker.set_memory_hold(action.hold);
    let was = {
        let mut st = d.memguard.lock();
        let low = action.hold.map(|_| (m.available_mb, m.compressed_mb));
        std::mem::replace(&mut st.low, low).is_some()
    };
    if was != action.hold.is_some() {
        let (free, compressed) = (m.available_mb, m.compressed_mb);
        if was {
            tracing::info!(free, compressed, "memory: new steps start again");
        } else {
            tracing::warn!(free, compressed, "memory runs low: no new steps");
        }
    }
    if !action.end_one {
        return;
    }
    let steps = running(&roots(d));
    match victim(reader, &steps, m.total_mb) {
        Some((s, pid, used_mb)) => {
            let stop = end(s, pid, used_mb, m);
            if !s.agent {
                let dir = s.dir.clone();
                // Asks the host, which may be slow to answer on a machine in this state.
                crate::bg::spawn_loop(d, "memory-stop", move |_| {
                    mason_step_host::client::stop_or_reap(&dir, 2000, "memory guard");
                    false
                });
            }
            tracing::warn!(host = %s.dir.display(), "{}", stop.text());
        }
        None => tracing::warn!(
            free = m.available_mb,
            compressed = m.compressed_mb,
            "the machine runs out of memory, and no step's process is large"
        ),
    }
}

pub fn spawn(d: &Arc<Daemon>) {
    let mut decider = Decider::default();
    let mut n = 0u64;
    crate::bg::spawn_loop(d, "memory-guard", move |weak| {
        crate::bg::sleep(EVERY);
        let Some(d) = weak.upgrade() else {
            return false;
        };
        if let Some(m) = mason_platform::memory::machine() {
            tick(&d, &mut decider, &m, &Reader::default());
        }
        if n.is_multiple_of(COLLECT_EVERY) {
            d.memguard.collect(&roots(&d), now_ms());
        }
        n += 1;
        true
    });
}

/// The machine running low, and each process stopped for its memory in the last hour.
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    d.memguard.alerts()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1024;

    fn m(available_gb: u64, compressed_gb: u64) -> Machine {
        Machine {
            total_mb: 256 * GB,
            available_mb: available_gb * GB,
            compressed_mb: compressed_gb * GB,
        }
    }

    #[test]
    fn steps_are_held_when_low_and_one_process_ends_after_two_critical_readings() {
        let mut d = Decider::default();
        assert_eq!(d.next(&m(100, 0)), Action::default());
        let low = d.next(&m(15, 0));
        assert_eq!(low.hold, Some((15 * GB, 16 * GB)));
        assert!(!low.end_one);
        // Held for what is compressed: the floor named is one that the free memory is under.
        assert_eq!(d.next(&m(40, 130)).hold, Some((40 * GB, 64 * GB)));

        assert!(!d.next(&m(20, 300)).end_one, "one reading is not enough");
        assert!(!d.next(&m(100, 0)).end_one);
        assert!(!d.next(&m(20, 300)).end_one, "the count began again");
        assert!(d.next(&m(20, 330)).end_one);
        // The memory of the one just ended has time to come back.
        assert!(!d.next(&m(20, 330)).end_one);
        assert!(d.next(&m(20, 330)).end_one, "it did not help: the next one");
    }

    const A: u32 = 3_000_000_000;
    const B: u32 = 3_000_000_100;

    fn two_steps() -> (Reader, Vec<Running>) {
        let reader = Reader {
            processes: || {
                [(A, 1), (A + 1, A), (B, 1), (B + 1, B), (B + 50, 1)]
                    .map(|(pid, ppid)| ProcEntry {
                        pid,
                        ppid,
                        pgid: pid,
                        start: String::new(),
                    })
                    .to_vec()
            },
            // The largest of all, B + 50, belongs to no step.
            footprint: |pid| Some(u64::from(pid - A + 1) * GB * GB * GB),
        };
        let step = |name: &str, root| Running {
            dir: name.into(),
            root,
            agent: false,
            tree: vec![],
        };
        (reader, vec![step("a", A), step("b", B)])
    }

    #[test]
    fn the_largest_process_of_any_step_is_chosen_and_never_a_stranger() {
        let (reader, steps) = two_steps();
        let (s, pid, mb) = victim(&reader, &steps, 256 * GB).unwrap();
        assert_eq!((name_of(&s.dir), pid, mb), ("b".into(), B + 1, 102 * GB));
        assert!(
            victim(&reader, &steps[..1], 256 * GB).is_none(),
            "2 GB is not the cause"
        );
        assert!(victim(&reader, &steps[..1], 64 * GB).is_some());
        assert!(victim(&reader, &[], 256 * GB).is_none());
    }

    #[test]
    fn a_recorded_stop_is_shown_to_the_owner_for_an_hour() {
        let d = tempfile::tempdir().unwrap();
        let host = d.path().join("t7-test-r1");
        std::fs::create_dir(&host).unwrap();
        let mut stop = Stop::new(
            Why::Limit { limit_mb: 32 * GB },
            u32::MAX,
            40 * GB,
            &host,
            true,
        );
        stop.program = "/usr/bin/java".into();
        stop.write(&host).unwrap();
        let g = Memguard::default();
        g.collect(&[d.path().to_path_buf(), d.path().join("none")], stop.at_ms);
        let alerts = g.alerts();
        assert_eq!(alerts.len(), 1, "{alerts:?}");
        assert_eq!(alerts[0].0, "memory_stop:t7-test-r1");
        assert_eq!(alerts[0].1, "environment");
        assert_eq!(
            mason_core::notify::place_of(&alerts[0].0, &alerts[0].1),
            mason_core::notify::Place::Header
        );
        assert!(
            alerts[0]
                .2
                .starts_with("t7-test-r1: stopped at the memory limit: java"),
            "{alerts:?}"
        );
        g.collect(&[d.path().to_path_buf()], stop.at_ms + SHOWN_MS);
        assert!(g.alerts().is_empty());
    }

    #[test]
    fn repeated_stops_of_a_step_are_one_alert_that_counts_them() {
        let d = tempfile::tempdir().unwrap();
        let host = |name: &str| {
            let p = d.path().join(name);
            std::fs::create_dir(&p).unwrap();
            p
        };
        let (a, b) = (host("t7r1-1"), host("t8r2-1"));
        let stop = |dir: &Path, pid: u32, at_ms: u64| {
            let why = Why::Limit { limit_mb: 32 * GB };
            let mut s = Stop::new(why, pid, 40 * GB, dir, false);
            s.program = "/usr/bin/star".into();
            s.at_ms = at_ms;
            s.write(dir).unwrap();
        };
        let roots = [d.path().to_path_buf()];
        let g = Memguard::default();
        let collect = |at| {
            g.collect(&roots, at);
            g.alerts()
        };

        stop(&a, u32::MAX - 2, 1000);
        let first = collect(1000);
        assert_eq!(first.len(), 1, "{first:?}");
        assert!(!first[0].2.contains("times"), "{first:?}");

        stop(&a, u32::MAX - 1, 2000);
        let second = collect(2000);
        assert_eq!(second.len(), 1, "{second:?}");
        assert_eq!(second[0].0, first[0].0);
        let said = format!(
            "t7r1-1: stopped at the memory limit 2 times, last: star (pid {}) used 40.0 GB",
            u32::MAX - 1
        );
        assert!(second[0].2.starts_with(&said), "{second:?}");
        // The same record read again is no further stop.
        assert_eq!(collect(3000), second);

        // What the host noted between two readings counts too.
        for _ in 0..5 {
            mason_step_host::registry::note_stop(&a, "memory limit", "again");
        }
        mason_step_host::registry::note_stop(&a, "memory guard", "another matter");
        assert!(collect(4000)[0].2.contains(" 5 times, last: "));

        stop(&b, u32::MAX, 5000);
        let both = collect(5000);
        let keys: Vec<&str> = both.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(keys, ["memory_stop:t7r1-1", "memory_stop:t8r2-1"]);
        assert!(!both[1].2.contains("times"), "{both:?}");

        assert!(collect(5000 + SHOWN_MS).is_empty());
    }
}
