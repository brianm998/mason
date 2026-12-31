// SPDX-License-Identifier: GPL-3.0-or-later

//! The stall watcher: a suite, a command step or a `mason run` child whose
//! process tree has gone silent. Processes under a test run are sometimes left
//! stopped (state `T`), and the run then sits until its time limit with its slot
//! held. Three rules, each off at zero:
//!
//! * no new output for `dump_after`, whatever the CPU does: once per run, a stack
//!   dump of the busiest processes is saved beside the log (`stacks.rs`, s4860);
//! * silent for `cont_after` with a stopped process in the tree: SIGCONT every
//!   stopped process (counted);
//! * silent for `kill_after`: the tree is killed, unless a member of it is
//!   waiting on a MASON lease (a nested `mason run`), which is waiting its
//!   turn, not stuck.
//!
//! Held or waiting time is not silence: while any member of the tree is held by the heat
//! shed or waiting on a lease, the silence clock restarts every reading, so after the hold
//! the tree gets the full `cont_after` / `kill_after` again.
//!
//! A process the heat shed (`shed.rs`) holds stopped is held on purpose: its tree counts as
//! waiting (spared, never killed) and the process is not continued here.
//!
//! Silent means no new output bytes and no CPU movement anywhere in the tree
//! since the last progress. The decision ([`tick`]) is pure; [`Watch`] reads
//! `ps`, sends the signals and tells the daemon.

use crate::daemon::{now_ms, Daemon};
use crate::hung::{read_ps, tree_of, Proc};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The project's stall keys, in milliseconds. Zero turns a rule off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Thresholds {
    pub cont_after_ms: u64,
    pub kill_after_ms: u64,
    pub dump_after_ms: u64,
}

impl Thresholds {
    pub fn new(cont_after: Duration, kill_after: Duration) -> Thresholds {
        Thresholds {
            cont_after_ms: cont_after.as_millis() as u64,
            kill_after_ms: kill_after.as_millis() as u64,
            dump_after_ms: 0,
        }
    }
    /// With the stack dump after `dump_after` without output (`dump_after_s`).
    pub fn with_dump(mut self, dump_after: Duration) -> Thresholds {
        self.dump_after_ms = dump_after.as_millis() as u64;
        self
    }
    pub fn off(&self) -> bool {
        self.cont_after_ms == 0 && self.kill_after_ms == 0 && self.dump_after_ms == 0
    }
}

/// What the watcher remembers between readings.
#[derive(Clone, Debug)]
pub struct State {
    last_progress: u64,
    /// The last real progress (output or CPU), unaffected by holds.
    real_progress: u64,
    cpu: Option<u64>,
    bytes: u64,
    last_cont: Option<u64>,
    /// The last new output, or the end of the last hold: CPU does not move it.
    last_output: u64,
    dumped: bool,
}

impl State {
    pub fn new(now: u64) -> State {
        State {
            last_progress: now,
            real_progress: now,
            cpu: None,
            bytes: 0,
            last_cont: None,
            last_output: now,
            dumped: false,
        }
    }
    /// A spawn hold (syspolicyd down) is on: the time is not silence, so the clock restarts.
    pub fn hold(&mut self, now: u64) {
        self.last_progress = now;
        self.real_progress = now;
        self.last_output = now;
    }
    /// Milliseconds with no progress, as of the last reading.
    pub fn silent_ms(&self, now: u64) -> u64 {
        now.saturating_sub(self.last_progress)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// SIGCONT these processes.
    Cont(Vec<u32>),
    /// Kill the tree; it has been silent this many ms.
    Kill(u64),
    /// Silent long enough to kill, but a member waits on a lease: spared.
    Spared,
    /// No output for this many ms: save the tree's stacks (once per run).
    Dump(u64),
}

/// One reading of the tree under `root`. `bytes` is the output so far;
/// `waiting` the pids of lease requests still waiting for their turn.
pub fn tick(
    st: &mut State,
    th: &Thresholds,
    now: u64,
    procs: &[Proc],
    root: u32,
    bytes: u64,
    waiting: &HashSet<u32>,
) -> Option<Action> {
    let tree = tree_of(procs, root);
    if tree.is_empty() {
        return None;
    }
    let cpu: u64 = tree.iter().map(|p| p.cpu_ms).sum();
    // CPU that went down is a process that ended: that is movement too.
    if st.cpu != Some(cpu) || bytes != st.bytes {
        st.last_progress = now;
        st.real_progress = now;
    }
    if bytes != st.bytes {
        st.last_output = now;
    }
    st.cpu = Some(cpu);
    st.bytes = bytes;
    // A hold restarts the silence clock; the spared count still marks a hold that
    // covered a silence long enough to kill.
    if tree.iter().any(|p| waiting.contains(&p.pid)) {
        st.last_progress = now;
        st.last_output = now;
        let quiet = now.saturating_sub(st.real_progress);
        return (th.kill_after_ms > 0 && quiet >= th.kill_after_ms).then_some(Action::Spared);
    }
    let unheard = now.saturating_sub(st.last_output);
    if th.dump_after_ms > 0 && unheard >= th.dump_after_ms && !st.dumped {
        st.dumped = true;
        return Some(Action::Dump(unheard));
    }
    let silent = st.silent_ms(now);
    let stopped: Vec<u32> = tree.iter().filter(|p| p.stopped).map(|p| p.pid).collect();
    if th.cont_after_ms > 0
        && silent >= th.cont_after_ms
        && !stopped.is_empty()
        && st
            .last_cont
            .is_none_or(|c| now.saturating_sub(c) >= th.cont_after_ms)
    {
        st.last_cont = Some(now);
        return Some(Action::Cont(stopped));
    }
    if th.kill_after_ms > 0 && silent >= th.kill_after_ms {
        return Some(Action::Kill(silent));
    }
    None
}

/// The processes of a [`Action::Cont`] that the heat shed does not hold stopped.
pub fn unheld(pids: Vec<u32>, held: &HashSet<u32>) -> Vec<u32> {
    pids.into_iter().filter(|p| !held.contains(p)).collect()
}

/// "no output or CPU for 30 min" (seconds when under a minute).
pub fn stalled_text(silent_ms: u64) -> String {
    format!("stalled: no output or CPU for {}", span_text(silent_ms))
}

fn span_text(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 60 {
        format!("{} min", s / 60)
    } else {
        format!("{s} s")
    }
}

/// SIGCONT one process. False when it could not be signalled.
pub fn cont(pid: u32) -> bool {
    mason_platform::process::signal_process(pid, mason_platform::process::Signal::Cont).is_ok()
}

/// SIGKILL a process group (a `mason run` child's tree, which leads its own).
///
/// No kill-ledger line is written here: the call sites hold a process group, not the
/// host directory (s555).
pub fn kill_group(pgid: u32) {
    let _ = mason_platform::process::signal_group(pgid, mason_platform::process::Signal::Kill);
}

/// A watcher on one step host's tree. Dropping it stops the watching.
pub struct Watch {
    done: Arc<AtomicBool>,
    thread: std::thread::Thread,
    stalled: Arc<Mutex<Option<String>>>,
    /// Locked while a dump is taken, so a reader waits for one in progress.
    stacks: Arc<Mutex<Option<String>>>,
    d: Arc<Daemon>,
    host: String,
    log: PathBuf,
}

impl Watch {
    /// Watch the child of step host `host_id` (its pid is read from the host's own
    /// record) with `log` as its output. `note` is told what was done. `None` when
    /// every rule is off.
    pub fn start(
        d: &Arc<Daemon>,
        host_id: &str,
        log: PathBuf,
        th: Thresholds,
        note: impl Fn(String) + Send + 'static,
    ) -> Option<Watch> {
        if th.off() {
            return None;
        }
        let done = Arc::new(AtomicBool::new(false));
        let stalled = Arc::new(Mutex::new(None));
        let stacks = Arc::new(Mutex::new(None));
        if th.kill_after_ms > 0 {
            d.watched
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(host_id.to_string());
        }
        let (d2, done2, stalled2, id) = (
            d.clone(),
            done.clone(),
            stalled.clone(),
            host_id.to_string(),
        );
        let watched_log = log.clone();
        let stacks2 = stacks.clone();
        let thread = std::thread::spawn(move || {
            // A panic is recorded and the watch starts over: a dead watcher never kills its hung
            // step (#2926).
            loop {
                let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let dir = d2.cfg.hosts_dir().join(&id);
                    let mut st = State::new(now_ms());
                    while !done2.load(Ordering::SeqCst) {
                        std::thread::park_timeout(d2.cfg.watch_tick);
                        if done2.load(Ordering::SeqCst) || d2.is_shutting_down() {
                            return;
                        }
                        let root = match mason_step_host::registry::HostInfo::read(&dir) {
                            Ok(i) if i.child_pid > 1 => i.child_pid,
                            _ => continue,
                        };
                        if mason_platform::process::spawn_held() {
                            st.hold(now_ms());
                            continue;
                        }
                        let procs = read_ps();
                        let bytes = std::fs::metadata(&log).map_or(0, |m| m.len());
                        let now = now_ms();
                        let held = d2.shed.held_pids();
                        let mut waiting = d2.broker.waiting_pids();
                        waiting.extend(&held);
                        match tick(&mut st, &th, now, &procs, root, bytes, &waiting) {
                            Some(Action::Cont(pids)) => {
                                let n = unheld(pids, &held).iter().filter(|p| cont(**p)).count();
                                if n > 0 {
                                    d2.stall_conts.fetch_add(1, Ordering::SeqCst);
                                    let text = format!(
                                "no output or CPU for {}; sent SIGCONT to {n} stopped process(es)",
                                mason_scheduler::since(now, now - st.silent_ms(now))
                            );
                                    tracing::warn!(host = %id, "{text}");
                                    note(text);
                                }
                            }
                            Some(Action::Kill(silent)) => {
                                let text = stalled_text(silent);
                                tracing::warn!(host = %id, "{text}; stopping its tree");
                                *stalled2.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(text.clone());
                                d2.stall_kills.fetch_add(1, Ordering::SeqCst);
                                note(text);
                                d2.stop_log
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .record(&id, std::time::Instant::now());
                                mason_step_host::client::stop_or_reap(&dir, 1000, "daemon");
                                return;
                            }
                            Some(Action::Dump(unheard)) => {
                                let mut slot = stacks2.lock().unwrap_or_else(|e| e.into_inner());
                                let cmd = d2.cfg.dump_cmd.as_deref();
                                let Some(path) = crate::stacks::dump(cmd, &procs, root, &log)
                                else {
                                    tracing::warn!(host = %id, "no stack dump could be saved");
                                    continue;
                                };
                                let said = format!("no output for {}", span_text(unheard));
                                let text = format!("{said}; stack saved to {}", path.display());
                                tracing::warn!(host = %id, "{text}");
                                let frames = std::fs::read_to_string(&path)
                                    .map(|t| crate::stacks::excerpt(&t))
                                    .unwrap_or_default();
                                *slot = Some(format!(
                                    "{text}. Frames of the main or test thread then:\n```\n{frames}\n```\n"
                                ));
                                drop(slot);
                                note(text);
                            }
                            Some(Action::Spared) => {
                                d2.stall_spared.fetch_add(1, Ordering::SeqCst);
                            }
                            None => {}
                        }
                    }
                }));
                if attempt.is_ok() || done2.load(Ordering::SeqCst) || d2.is_shutting_down() {
                    return;
                }
                d2.record_bug(
                    "watch-panic",
                    &format!("the stall watcher for {id} panicked; restarting it"),
                );
                std::thread::park_timeout(d2.cfg.watch_tick);
            }
        });
        Some(Watch {
            done,
            thread: thread.thread().clone(),
            stalled,
            stacks,
            d: d.clone(),
            host: host_id.to_string(),
            log: watched_log,
        })
    }

    /// Why the watcher killed the tree, if it did.
    pub fn stalled(&self) -> Option<String> {
        self.stalled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// What feedback says of the stack dump, if one was saved; waits for one being taken.
    pub fn stacks(&self) -> Option<String> {
        self.stacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        self.thread.unpark();
        self.d
            .watched
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.host);
        // The run is over and its output read: one line on what the Xcode cache did, where a
        // project uses one (decision 1406). A log that reports no cache is left alone.
        if self.d.projects().values().any(|p| p.xcode_cache.is_some()) {
            crate::xcodecache::note_hit_rate(&self.log);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, ppid: u32, cpu_ms: u64, stopped: bool) -> Proc {
        Proc {
            pid,
            ppid,
            pgid: 10,
            cpu_ms,
            stopped,
        }
    }
    const TH: Thresholds = Thresholds {
        cont_after_ms: 100,
        kill_after_ms: 300,
        dump_after_ms: 0,
    };

    #[test]
    fn held_time_is_not_silence() {
        let procs = [p(10, 1, 5, false)];
        let mut st = State::new(0);
        let none = HashSet::new();
        assert_eq!(tick(&mut st, &TH, 0, &procs, 10, 0, &none), None);
        st.hold(250); // a hold covered the silence
        assert_eq!(tick(&mut st, &TH, 400, &procs, 10, 0, &none), None);
        assert_eq!(
            tick(&mut st, &TH, 550, &procs, 10, 0, &none),
            Some(Action::Kill(300)),
            "the full limit counts again from the end of the hold"
        );
    }

    #[test]
    fn a_stopped_descendant_is_continued_after_silence_and_not_before() {
        let procs = [p(10, 1, 5, false), p(11, 10, 0, true)];
        let mut st = State::new(0);
        let none = HashSet::new();
        assert_eq!(tick(&mut st, &TH, 0, &procs, 10, 0, &none), None);
        assert_eq!(tick(&mut st, &TH, 99, &procs, 10, 0, &none), None);
        assert_eq!(
            tick(&mut st, &TH, 100, &procs, 10, 0, &none),
            Some(Action::Cont(vec![11]))
        );
        // Not again until another cont_after has passed.
        assert_eq!(tick(&mut st, &TH, 150, &procs, 10, 0, &none), None);
        assert_eq!(
            tick(&mut st, &TH, 200, &procs, 10, 0, &none),
            Some(Action::Cont(vec![11]))
        );
    }

    #[test]
    fn output_or_cpu_movement_is_progress() {
        let none = HashSet::new();
        let mut st = State::new(0);
        let a = [p(10, 1, 5, false), p(11, 10, 0, true)];
        let b = [p(10, 1, 6, false), p(11, 10, 0, true)];
        let th = Thresholds {
            cont_after_ms: 0,
            kill_after_ms: 100,
            dump_after_ms: 0,
        };
        assert_eq!(tick(&mut st, &th, 90, &a, 10, 0, &none), None);
        // CPU moved at 150: the silence starts over.
        assert_eq!(tick(&mut st, &th, 150, &b, 10, 0, &none), None);
        assert_eq!(tick(&mut st, &th, 240, &b, 10, 0, &none), None);
        // New output at 250.
        assert_eq!(tick(&mut st, &th, 250, &b, 10, 7, &none), None);
        assert_eq!(tick(&mut st, &th, 340, &b, 10, 7, &none), None);
        assert!(tick(&mut st, &th, 350, &b, 10, 7, &none).is_some());
    }

    #[test]
    fn a_silent_tree_is_killed_unless_a_member_waits_on_a_lease() {
        let procs = [p(10, 1, 5, false), p(11, 10, 0, false)];
        let mut st = State::new(0);
        let waiting = HashSet::from([11]);
        tick(&mut st, &TH, 0, &procs, 10, 0, &waiting);
        assert_eq!(
            tick(&mut st, &TH, 1000, &procs, 10, 0, &waiting),
            Some(Action::Spared)
        );
        // The wait ended: the clock restarted at 1000.
        assert_eq!(
            tick(&mut st, &TH, 1299, &procs, 10, 0, &HashSet::new()),
            None
        );
        assert_eq!(
            tick(&mut st, &TH, 1300, &procs, 10, 0, &HashSet::new()),
            Some(Action::Kill(300))
        );
    }

    #[test]
    fn a_waiting_tree_is_not_continued_while_it_waits_but_is_after_the_wait() {
        let procs = [p(10, 1, 5, false), p(11, 10, 0, true)];
        let mut st = State::new(0);
        let waiting = HashSet::from([11]);
        tick(&mut st, &TH, 0, &procs, 10, 0, &waiting);
        assert_eq!(
            tick(&mut st, &TH, 1000, &procs, 10, 0, &waiting),
            Some(Action::Spared)
        );
        let none = HashSet::new();
        assert_eq!(tick(&mut st, &TH, 1099, &procs, 10, 0, &none), None);
        assert_eq!(
            tick(&mut st, &TH, 1100, &procs, 10, 0, &none),
            Some(Action::Cont(vec![11]))
        );
    }

    #[test]
    fn a_tree_held_for_heat_is_spared_and_its_held_processes_are_not_continued() {
        // The shed stopped 11 and 12; 13 was stopped by something else.
        let procs = [
            p(10, 1, 5, false),
            p(11, 10, 0, true),
            p(12, 10, 0, true),
            p(13, 10, 0, true),
        ];
        let held = HashSet::from([11, 12]);
        let mut st = State::new(0);
        let th = Thresholds {
            cont_after_ms: 0,
            kill_after_ms: 300,
            dump_after_ms: 0,
        };
        tick(&mut st, &th, 0, &procs, 10, 0, &held);
        assert_eq!(
            tick(&mut st, &th, 1000, &procs, 10, 0, &held),
            Some(Action::Spared)
        );
        let mut st = State::new(0);
        let only13 = HashSet::new();
        tick(&mut st, &TH, 0, &procs, 10, 0, &only13);
        let Some(Action::Cont(pids)) = tick(&mut st, &TH, 100, &procs, 10, 0, &only13) else {
            panic!("expected a continue")
        };
        assert_eq!(unheld(pids, &held), vec![13]);
    }

    #[test]
    fn zero_turns_a_rule_off() {
        let th = Thresholds::default();
        assert!(th.off());
        let procs = [p(10, 1, 5, false), p(11, 10, 0, true)];
        let mut st = State::new(0);
        tick(&mut st, &th, 0, &procs, 10, 0, &HashSet::new());
        assert_eq!(
            tick(&mut st, &th, 1_000_000, &procs, 10, 0, &HashSet::new()),
            None
        );
        let only_kill = Thresholds {
            cont_after_ms: 0,
            kill_after_ms: 300,
            dump_after_ms: 0,
        };
        assert_eq!(
            tick(
                &mut st,
                &only_kill,
                1_000_000,
                &procs,
                10,
                0,
                &HashSet::new()
            ),
            Some(Action::Kill(1_000_000))
        );
    }

    #[test]
    fn the_reason_names_minutes() {
        assert_eq!(
            stalled_text(30 * 60_000),
            "stalled: no output or CPU for 30 min"
        );
        assert_eq!(stalled_text(2_000), "stalled: no output or CPU for 2 s");
    }

    #[test]
    fn a_hold_is_not_silence_heat_shed_or_lease_wait() {
        let th = Thresholds {
            cont_after_ms: 0,
            kill_after_ms: 300,
            dump_after_ms: 0,
        };
        let procs = [p(10, 1, 5, false), p(11, 10, 0, true)];
        for held in [HashSet::from([11]), HashSet::from([10])] {
            let none = HashSet::new();
            let mut st = State::new(0);
            tick(&mut st, &th, 0, &procs, 10, 0, &held);
            for now in [400, 1000, 5000, 9000] {
                assert_eq!(
                    tick(&mut st, &th, now, &procs, 10, 0, &held),
                    Some(Action::Spared)
                );
            }
            // The hold ends: the tree gets the whole kill_after again.
            assert_eq!(tick(&mut st, &th, 9001, &procs, 10, 0, &none), None);
            assert_eq!(tick(&mut st, &th, 9299, &procs, 10, 0, &none), None);
            assert_eq!(
                tick(&mut st, &th, 9300, &procs, 10, 0, &none),
                Some(Action::Kill(300))
            );
        }
    }

    #[test]
    fn a_tree_with_no_hold_is_continued_and_killed_as_before() {
        let procs = [p(10, 1, 5, false), p(11, 10, 0, true)];
        let none = HashSet::new();
        let mut st = State::new(0);
        tick(&mut st, &TH, 0, &procs, 10, 0, &none);
        assert_eq!(tick(&mut st, &TH, 99, &procs, 10, 0, &none), None);
        assert_eq!(
            tick(&mut st, &TH, 100, &procs, 10, 0, &none),
            Some(Action::Cont(vec![11]))
        );
        let plain = [p(10, 1, 5, false)];
        assert_eq!(
            tick(&mut st, &TH, 300, &plain, 10, 0, &none),
            Some(Action::Kill(300))
        );
    }

    #[test]
    fn a_dump_comes_once_after_silence_in_output_although_cpu_moves() {
        let th = Thresholds::default().with_dump(Duration::from_millis(100));
        let none = HashSet::new();
        let mut st = State::new(0);
        let mut at = |now, cpu, bytes| {
            let procs = [p(10, 1, cpu, false)];
            tick(&mut st, &th, now, &procs, 10, bytes, &none)
        };
        assert_eq!(at(0, 1, 3), None);
        assert_eq!(at(99, 2, 3), None);
        assert_eq!(at(100, 3, 3), Some(Action::Dump(100)));
        assert_eq!(at(500, 4, 3), None);
        // Once per run: not again after new output either.
        assert_eq!(at(600, 5, 9), None);
        assert_eq!(at(900, 6, 9), None);
    }

    #[test]
    fn held_time_does_not_count_toward_a_dump() {
        let th = Thresholds::default().with_dump(Duration::from_millis(100));
        let procs = [p(10, 1, 5, false), p(11, 10, 0, false)];
        let (none, held) = (HashSet::new(), HashSet::from([11]));
        let mut st = State::new(0);
        assert_eq!(tick(&mut st, &th, 0, &procs, 10, 0, &none), None);
        assert_eq!(tick(&mut st, &th, 500, &procs, 10, 0, &held), None);
        assert_eq!(tick(&mut st, &th, 599, &procs, 10, 0, &none), None);
        st.hold(650); // a spawn hold restarts the clock too
        assert_eq!(tick(&mut st, &th, 749, &procs, 10, 0, &none), None);
        assert_eq!(
            tick(&mut st, &th, 750, &procs, 10, 0, &none),
            Some(Action::Dump(100))
        );
    }

    #[test]
    fn zero_turns_the_dump_off() {
        let th = Thresholds::new(Duration::ZERO, Duration::from_secs(9)).with_dump(Duration::ZERO);
        let procs = [p(10, 1, 5, false)];
        let mut st = State::new(0);
        tick(&mut st, &th, 0, &procs, 10, 0, &HashSet::new());
        assert_eq!(
            tick(&mut st, &th, 8_000, &procs, 10, 0, &HashSet::new()),
            None
        );
    }
}
