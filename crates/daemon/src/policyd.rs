// SPDX-License-Identifier: GPL-3.0-or-later

//! How busy macOS's `syspolicyd` is, for the `compile` gate (s502, decision 0495).
//!
//! `syspolicyd` scans every new executable the first time it runs, signed or not. Measured on
//! 2026-11-16 on the owner's Intel Mac: about 0.3 to 0.8 CPU s for each fresh 40 MB test binary,
//! about 0.03 s for a 0.5 MB one, nothing for a repeat launch and nothing for a file written but
//! not run; ad-hoc signing made no difference. A workspace build links about 180 such binaries,
//! and ten tasks building and testing at once kept `syspolicyd` at 7 cores until WindowServer's
//! watchdog killed the owner's session. CPU use cannot hold that back: the scans are Apple's
//! process, and the compiles that cause them are mostly waiting on it.
//!
//! The scheduler is pure and is only handed a number. The reading comes from `/bin/ps`, which is
//! set-uid root and can read a root process's CPU time (`proc_pid_rusage` cannot); it is an Apple
//! binary that never changes, so running it adds nothing to `syspolicyd`'s own work. It runs on
//! a thread of its own, so a slow `ps` never blocks the broker.
//!
//! A `syspolicyd` that is alive but stuck ([`Jam`]) is noticed by asking for something and
//! timing the answer from another thread, which starts no process. On 2026-12-30 it finished
//! about one check in 4.5 minutes for an hour and a half while the sampler's own `ps` went on
//! answering (`ps` is Apple's, and was not held up), so an unanswered `ps` alone is not enough:
//! while the reading stays high, one tiny new script is started, which `syspolicyd` has to
//! check before it runs.

use std::collections::VecDeque;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU32, Ordering};
#[cfg(target_os = "macos")]
use std::sync::mpsc::{channel, Sender};
#[cfg(any(target_os = "macos", all(test, unix)))]
use std::sync::mpsc::{Receiver, RecvTimeoutError};
#[cfg(target_os = "macos")]
use std::sync::Weak;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
#[cfg(any(target_os = "macos", all(test, unix)))]
use std::time::Duration;
use std::time::Instant;

/// A busy reading keeps counting for this long, so compiles do not pile back in the moment the
/// scans pause between two test binaries.
pub const HOLD_MS: u64 = 30_000;

#[cfg(target_os = "macos")]
const EVERY: Duration = Duration::from_secs(5);

/// No reading yet, or the reading failed.
const NONE: u32 = u32::MAX;

/// Where the number comes from. Tests inject their own.
pub trait PolicySource: Send + Sync + std::fmt::Debug {
    /// `syspolicyd`'s recent CPU use in percent of one core (700 is seven cores), or `None`
    /// if nothing is known (another OS, or `ps` failed).
    fn busy_pct(&self) -> Option<u32>;
}

/// A fixed, settable value.
#[derive(Debug)]
pub struct FakePolicy(AtomicU32);

impl FakePolicy {
    pub fn new(pct: u32) -> Arc<FakePolicy> {
        Arc::new(FakePolicy(AtomicU32::new(pct)))
    }
    pub fn set(&self, pct: u32) {
        self.0.store(pct, Ordering::SeqCst);
    }
}

impl PolicySource for FakePolicy {
    fn busy_pct(&self) -> Option<u32> {
        Some(self.0.load(Ordering::SeqCst))
    }
}

/// `ps -o time=` as seconds: `MM:SS.ss` (minutes may run past 59), `HH:MM:SS` or
/// `D-HH:MM:SS`, with surrounding spaces.
pub fn parse_cputime(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (days, rest) = match s.split_once('-') {
        Some((d, r)) => (d.parse::<f64>().ok()?, r),
        None => (0.0, s),
    };
    let parts: Vec<&str> = rest.split(':').collect();
    let nums: Vec<f64> = parts
        .iter()
        .map(|p| p.parse::<f64>().ok())
        .collect::<Option<_>>()?;
    let secs = match nums.as_slice() {
        [m, s] => m * 60.0 + s,
        [h, m, s] => h * 3600.0 + m * 60.0 + s,
        _ => return None,
    };
    Some(days * 86_400.0 + secs)
}

/// The pid of `syspolicyd` in `ps -A -o pid=,comm=` output.
pub fn find_pid(ps_out: &str) -> Option<u32> {
    ps_out.lines().find_map(|l| {
        let (pid, comm) = l.trim().split_once(char::is_whitespace)?;
        let comm = comm.trim();
        (comm == "syspolicyd" || comm.ends_with("/syspolicyd")).then(|| pid.parse().ok())?
    })
}

/// Samples with no `syspolicyd` pid before the pipeline holds new non-Apple processes: the hold
/// starts on the sample after this many (more than 2 missing).
pub const DOWN_AFTER: u32 = 2;

/// Counts consecutive samples that found no `syspolicyd`. Pure.
#[derive(Debug, Default)]
pub struct Down {
    missing: u32,
}

impl Down {
    /// One sample: `found` is whether a live `syspolicyd` answered. Returns whether new
    /// non-Apple processes are held. The hold lifts on the first live sample.
    pub fn sample(&mut self, found: bool) -> bool {
        if found {
            self.missing = 0;
        } else {
            self.missing = self.missing.saturating_add(1);
        }
        self.missing > DOWN_AFTER
    }
}

/// A `ps` or a probe with no answer for this long means `syspolicyd` is stuck. A healthy check
/// takes well under a second, and this Mac's bursts of full CPU pass in seconds; in the jam of
/// 2026-12-30 an answer took about 270 s.
pub const ANSWER_LIMIT_MS: u64 = 60_000;
/// An answer within this is a normal one.
pub const NORMAL_ANSWER_MS: u64 = 10_000;
/// A `ps` or probe still running after this long is killed, so that another can be asked: one
/// that never comes back must not keep the hold on for good. Twice the 270 s a check took in the
/// jam of 2026-12-30.
pub const GIVE_UP_MS: u64 = 10 * 60_000;
/// Normal answers in a row that lift a jam.
pub const CLEAR_AFTER: u32 = 3;
/// The reading must have stayed at or over the limit this long before a probe is started.
pub const SUSPECT_FOR_MS: u64 = 30_000;
/// Least time between two probes while the reading stays high.
pub const PROBE_EVERY_MS: u64 = 60_000;
/// Least time between two probes while stuck: how soon a recovery is seen.
pub const PROBE_STUCK_EVERY_MS: u64 = 10_000;
/// How long the alert that a jam has cleared stays open.
pub const CLEARED_ALERT_MS: u64 = 10 * 60_000;

/// One thing `syspolicyd` has to let happen, asked for one at a time. Pure.
#[derive(Debug, Default)]
pub struct Asked {
    since: Option<u64>,
    stuck: bool,
    normal: u32,
}

impl Asked {
    /// Ask at `now_ms`. False, and nothing to start, while the last request is unanswered.
    pub fn ask(&mut self, now_ms: u64) -> bool {
        let free = self.since.is_none();
        if free {
            self.since = Some(now_ms);
        }
        free
    }

    pub fn answered(&mut self, now_ms: u64) {
        let Some(at) = self.since.take() else {
            return;
        };
        let took = now_ms.saturating_sub(at);
        if took > NORMAL_ANSWER_MS {
            self.stuck |= took >= ANSWER_LIMIT_MS;
            self.normal = 0;
        } else if self.stuck {
            self.normal += 1;
            self.stuck = self.normal < CLEAR_AFTER;
        }
    }

    /// Whether the unanswered request has had long enough and its process is to be killed.
    pub fn overdue(&self, now_ms: u64) -> bool {
        self.outstanding_ms(now_ms)
            .is_some_and(|ms| ms >= GIVE_UP_MS)
    }

    /// The process of an overdue request has been killed and is gone. No answer: still stuck,
    /// and the next request may be made.
    pub fn given_up(&mut self) {
        self.since = None;
        self.stuck = true;
        self.normal = 0;
    }

    /// The request could not be made at all: that is no answer.
    pub fn abandoned(&mut self) {
        self.since = None;
    }

    pub fn outstanding_ms(&self, now_ms: u64) -> Option<u64> {
        self.since.map(|at| now_ms.saturating_sub(at))
    }

    fn check(&mut self, now_ms: u64) -> bool {
        if self
            .outstanding_ms(now_ms)
            .is_some_and(|ms| ms >= ANSWER_LIMIT_MS)
        {
            self.stuck = true;
            self.normal = 0;
        }
        self.stuck
    }
}

/// What the sampler's findings mean at one moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// New non-Apple processes are held.
    pub hold: bool,
    /// `syspolicyd` is stuck.
    pub stuck: bool,
    /// The number for the `compile` gate, at or over the limit while stuck.
    pub pct: Option<u32>,
}

/// Is `syspolicyd` stuck? Pure: every time is passed in, from a monotonic clock.
#[derive(Debug)]
pub struct Jam {
    /// The reading from which `syspolicyd` is suspected.
    limit: u32,
    pub ps: Asked,
    pub probe: Asked,
    down: bool,
    reading: Option<u32>,
    high_since: Option<u64>,
    probed_at: Option<u64>,
    stuck: bool,
}

impl Jam {
    /// `limit` is `syspolicyd_max_pct`; 0 (no compile gate) takes the default.
    pub fn new(limit: u32) -> Jam {
        Jam {
            limit: if limit == 0 {
                crate::sched::DEFAULT_SYSPOLICYD_MAX_PCT
            } else {
                limit
            },
            ps: Asked::default(),
            probe: Asked::default(),
            down: false,
            reading: None,
            high_since: None,
            probed_at: None,
            stuck: false,
        }
    }

    /// The sampler's `ps` came back: whether `syspolicyd` counts as down, and its CPU use.
    pub fn sampled(&mut self, now_ms: u64, down: bool, reading: Option<u32>) {
        self.ps.answered(now_ms);
        self.down = down;
        self.reading = reading;
        if reading.is_some_and(|r| r >= self.limit) {
            self.high_since.get_or_insert(now_ms);
        } else {
            self.high_since = None;
        }
    }

    /// Whether to start a probe now; if so it counts as asked. Never while one is unanswered.
    pub fn start_probe(&mut self, now_ms: u64) -> bool {
        let every = if self.stuck {
            PROBE_STUCK_EVERY_MS
        } else {
            PROBE_EVERY_MS
        };
        let wanted = self.stuck
            || (!self.down
                && self
                    .high_since
                    .is_some_and(|at| now_ms.saturating_sub(at) >= SUSPECT_FOR_MS));
        let due = self
            .probed_at
            .is_none_or(|at| now_ms.saturating_sub(at) >= every);
        let start = wanted && due && self.probe.ask(now_ms);
        if start {
            self.probed_at = Some(now_ms);
        }
        start
    }

    pub fn verdict(&mut self, now_ms: u64) -> Verdict {
        let ps = self.ps.check(now_ms);
        let probe = self.probe.check(now_ms);
        // Once stuck, a request that is already slow keeps it so: no flapping while the other
        // one recovers.
        let slow = [&self.ps, &self.probe].iter().any(|a| {
            a.outstanding_ms(now_ms)
                .is_some_and(|ms| ms > NORMAL_ANSWER_MS)
        });
        self.stuck = ps || probe || (self.stuck && slow);
        Verdict {
            hold: self.down || self.stuck,
            stuck: self.stuck,
            pct: if self.stuck {
                Some(self.reading.unwrap_or(0).max(self.limit))
            } else {
                self.reading
            },
        }
    }
}

/// When the current jam began and when the last one cleared, on [`mono_ms`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Status {
    stuck_since: Option<u64>,
    cleared_at: Option<u64>,
}

impl Status {
    pub fn set(&mut self, now_ms: u64, stuck: bool) {
        match (stuck, self.stuck_since) {
            (true, None) => {
                self.stuck_since = Some(now_ms);
                self.cleared_at = None;
            }
            (false, Some(_)) => {
                self.stuck_since = None;
                self.cleared_at = Some(now_ms);
            }
            _ => {}
        }
    }
}

static STATUS: Mutex<Status> = Mutex::new(Status {
    stuck_since: None,
    cleared_at: None,
});

/// Milliseconds on a monotonic clock, so a step of the wall clock is no jam.
fn mono_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// The alerts for `syspolicyd`: stuck, cleared, or missing. Pure.
pub fn alerts_from(held: bool, status: Status, now_ms: u64) -> Vec<(String, String, String)> {
    let one = |key: &str, kind: &str, text: &str| {
        vec![(key.to_string(), kind.to_string(), text.to_string())]
    };
    if status.stuck_since.is_some() {
        return one(
            "syspolicyd_stuck",
            "environment",
            "macOS's program checker is stuck: new programs will hang, and MASON has stopped \
             starting work. Running work is left alone. When this happened on 2026-12-30, \
             restarting the Mac fixed it; nothing else has been tried",
        );
    }
    if held {
        return one(
            "syspolicyd_down",
            "paused",
            "macOS's syspolicyd is not running, so every new non-Apple program would hang. New \
             compiles, agents, test binaries and step hosts wait until it is back; running work \
             is left alone",
        );
    }
    if status
        .cleared_at
        .is_some_and(|at| now_ms.saturating_sub(at) < CLEARED_ALERT_MS)
    {
        return one(
            "syspolicyd_unstuck",
            "environment",
            "macOS's program checker is answering again: MASON is starting work again",
        );
    }
    Vec::new()
}

/// The open `syspolicyd` alert, if any.
pub fn alerts() -> Vec<(String, String, String)> {
    let status = *STATUS.lock().unwrap_or_else(|e| e.into_inner());
    alerts_from(mason_platform::process::spawn_held(), status, mono_ms())
}

/// CPU time samples turned into a held reading. Pure: the times are passed in.
#[derive(Debug, Default)]
pub struct Meter {
    last: Option<(u64, f64)>,
    /// (when, percent) for each interval, newest last, kept for [`HOLD_MS`].
    recent: VecDeque<(u64, u32)>,
}

impl Meter {
    /// A CPU-time sample (`cpu_s`, the process's total) taken at `now_ms`.
    pub fn add(&mut self, now_ms: u64, cpu_s: f64) {
        if let Some((at, before)) = self.last {
            let wall_ms = now_ms.saturating_sub(at);
            // A restarted syspolicyd starts its CPU time again from 0: skip that interval.
            if wall_ms > 0 && cpu_s >= before {
                let pct = ((cpu_s - before) * 100_000.0 / wall_ms as f64).round();
                self.recent
                    .push_back((now_ms, pct.clamp(0.0, f64::from(NONE - 1)) as u32));
            }
        }
        self.last = Some((now_ms, cpu_s));
        while self
            .recent
            .front()
            .is_some_and(|(at, _)| now_ms.saturating_sub(*at) > HOLD_MS)
        {
            self.recent.pop_front();
        }
    }

    /// The process was not found or `ps` failed: the next sample starts a new interval.
    pub fn lost(&mut self) {
        self.last = None;
    }

    /// The busiest interval within [`HOLD_MS`] of `now_ms`.
    pub fn reading(&self, now_ms: u64) -> Option<u32> {
        self.recent
            .iter()
            .filter(|(at, _)| now_ms.saturating_sub(*at) <= HOLD_MS)
            .map(|(_, p)| *p)
            .max()
    }
}

/// The real reading: a thread samples `syspolicyd` every few seconds. Its threads end once it is
/// dropped, so one process that starts many daemons does not collect them.
#[derive(Debug)]
pub struct Sampler {
    pct: AtomicU32,
    /// Never sent on: dropping these wakes each thread's nap, which ends it.
    #[cfg(target_os = "macos")]
    _stop: [Sender<()>; 3],
}

impl PolicySource for Sampler {
    fn busy_pct(&self) -> Option<u32> {
        let v = self.pct.load(Ordering::SeqCst);
        (v != NONE).then_some(v)
    }
}

impl Sampler {
    /// Start sampling. `limit` is `syspolicyd_max_pct`; probes are written under `data_dir`.
    /// `track` is given each thread started. On anything but macOS the reading is always `None`
    /// and no thread starts.
    pub fn start(
        data_dir: &Path,
        limit: u32,
        mut track: impl FnMut(JoinHandle<()>),
    ) -> Arc<Sampler> {
        #[cfg(target_os = "macos")]
        {
            let (sample_stop, sample_nap) = channel();
            let (probe_stop, probe_nap) = channel();
            let (watch_stop, watch_nap) = channel();
            let s = Arc::new(Sampler {
                pct: AtomicU32::new(NONE),
                _stop: [sample_stop, probe_stop, watch_stop],
            });
            let watch = Arc::new(Watch {
                // Weak: a thread holding the sampler would keep it, and itself, for ever.
                out: Arc::downgrade(&s),
                jam: Mutex::new(Jam::new(limit)),
                held: AtomicBool::new(false),
            });
            let dir = data_dir.join("syspolicyd-probe");
            clear_old_probes(&dir);
            let mut spawned = |t: std::io::Result<JoinHandle<()>>| {
                if let Ok(t) = t {
                    track(t);
                }
            };
            let me = watch.clone();
            spawned(start_thread("syspolicyd-sampler", move || {
                forever(|| me.sample(&sample_nap))
            }));
            let me = watch.clone();
            spawned(start_thread("syspolicyd-probe", move || {
                forever(|| me.probe(&dir, &probe_nap))
            }));
            spawned(start_thread("syspolicyd-watch", move || {
                forever(|| watch.watch(&watch_nap))
            }));
            s
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (data_dir, limit, &mut track);
            Arc::new(Sampler {
                pct: AtomicU32::new(NONE),
            })
        }
    }
}

/// Wait `dur`; false, at once, when the other end of `stop` is dropped.
#[cfg(any(target_os = "macos", all(test, unix)))]
pub(crate) fn nap(stop: &Receiver<()>, dur: Duration) -> bool {
    matches!(stop.recv_timeout(dur), Err(RecvTimeoutError::Timeout))
}

/// The one place this module starts a thread: a panic is logged, never a silent death.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn start_thread(
    name: &str,
    body: impl FnOnce() + Send + 'static,
) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).is_err() {
                tracing::error!("a syspolicyd thread panicked");
            }
        })
}

/// Run `body` again whenever it panics: a dead watch thread would leave the hold as it was.
/// `body` returns only when its sampler has been dropped.
#[cfg(target_os = "macos")]
fn forever(body: impl Fn()) {
    while std::panic::catch_unwind(std::panic::AssertUnwindSafe(&body)).is_err() {
        tracing::error!("a syspolicyd thread panicked; starting it again");
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// What the sampler, probe and watch threads share. The lock is never held across a process
/// start, so the watch thread goes on while the other two hang.
#[cfg(target_os = "macos")]
struct Watch {
    out: Weak<Sampler>,
    jam: Mutex<Jam>,
    /// Whether the last [`Watch::apply`] held new processes.
    held: AtomicBool,
}

#[cfg(target_os = "macos")]
impl Watch {
    fn jam(&self) -> std::sync::MutexGuard<'_, Jam> {
        self.jam.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Set the hold, the gate's number and the alert from what is known now.
    fn apply(&self) {
        let mut jam = self.jam();
        // Looked at under the lock, so nothing is set after `release`.
        let Some(out) = self.out.upgrade() else {
            return;
        };
        let now = mono_ms();
        let v = jam.verdict(now);
        STATUS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set(now, v.stuck);
        out.pct.store(v.pct.unwrap_or(NONE), Ordering::SeqCst);
        self.held.store(v.hold, Ordering::SeqCst);
        if mason_platform::process::set_spawn_hold(v.hold) != v.hold {
            tracing::warn!(
                hold = v.hold,
                "syspolicyd {}: new non-Apple processes {}",
                match (v.hold, v.stuck) {
                    (false, _) => "is back",
                    (true, true) => "is stuck",
                    (true, false) => "is down",
                },
                if v.hold { "are held" } else { "go ahead" }
            );
        }
    }

    /// The sampler is gone: nothing will lift a hold it left, so lift it now.
    fn release(&self) {
        let _jam = self.jam();
        if self.held.swap(false, Ordering::SeqCst) {
            *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Status::default();
            mason_platform::process::set_spawn_hold(false);
        }
    }

    /// Starts no process, so it goes on in a jam.
    fn watch(&self, stop: &Receiver<()>) {
        while nap(stop, Duration::from_secs(1)) {
            self.apply();
        }
        self.release();
    }

    /// One `ps` at a time: a hung one is waited for, then killed, and no other is started until
    /// it has gone.
    fn sample(&self, stop: &Receiver<()>) {
        let mut meter = Meter::default();
        let mut pid: Option<u32> = None;
        let mut down = Down::default();
        // Nothing is outstanding when this starts, also after a panic.
        self.jam().ps.abandoned();
        while self.out.strong_count() > 0 {
            let sample = match self.cpu_seconds(&mut pid) {
                Ok(sample) => sample,
                Err(GaveUp) => {
                    // It says nothing about whether syspolicyd is there.
                    self.jam().ps.given_up();
                    pid = None;
                    meter.lost();
                    self.apply();
                    continue;
                }
            };
            let now = crate::daemon::now_ms();
            match sample {
                Some(cpu_s) => meter.add(now, cpu_s),
                None => {
                    // Gone (it crashed and launchd has not restarted it) or ps failed: look it
                    // up again next time, and say nothing rather than something stale.
                    pid = None;
                    meter.lost();
                }
            }
            let hold = down.sample(sample.is_some());
            let reading = sample.and_then(|_| meter.reading(now));
            self.jam().sampled(mono_ms(), hold, reading);
            self.apply();
            if !nap(stop, EVERY) {
                return;
            }
        }
    }

    /// `syspolicyd`'s CPU time, finding its pid first if need be.
    fn cpu_seconds(&self, pid: &mut Option<u32>) -> Result<Option<f64>, GaveUp> {
        if pid.is_none() {
            self.jam().ps.ask(mono_ms());
            *pid = self
                .ps(&["-A", "-o", "pid=,comm="])?
                .as_deref()
                .and_then(find_pid);
        }
        let Some(p) = *pid else {
            return Ok(None);
        };
        self.jam().ps.ask(mono_ms());
        Ok(self
            .ps(&["-o", "time=", "-p", &p.to_string()])?
            .as_deref()
            .and_then(parse_cputime))
    }

    /// `/bin/ps` with `args`, its stdout if it exited 0.
    fn ps(&self, args: &[&str]) -> Result<Option<String>, GaveUp> {
        let mut cmd = std::process::Command::new("/bin/ps");
        cmd.args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        Ok(
            match run_limited(&mut cmd, || self.jam().ps.overdue(mono_ms())) {
                Ok(Ran::Answered(status, out)) => status
                    .success()
                    .then(|| String::from_utf8_lossy(&out).into_owned()),
                Ok(Ran::GaveUp) => return Err(GaveUp),
                Err(_) => None,
            },
        )
    }

    /// One probe at a time, and only when [`Jam::start_probe`] says so.
    fn probe(&self, dir: &Path, stop: &Receiver<()>) {
        let mut n = 0u64;
        self.jam().probe.abandoned();
        while nap(stop, Duration::from_secs(1)) {
            if !self.jam().start_probe(mono_ms()) {
                continue;
            }
            n += 1;
            let nonce = format!("{}-{}-{n}", std::process::id(), crate::daemon::now_ms());
            match run_probe(dir, &nonce, || self.jam().probe.overdue(mono_ms())) {
                Ok(Ran::Answered(..)) => self.jam().probe.answered(mono_ms()),
                Ok(Ran::GaveUp) => {
                    tracing::warn!("syspolicyd probe did not run; killed it");
                    self.jam().probe.given_up();
                }
                Err(e) => {
                    tracing::warn!("syspolicyd probe did not start: {e}");
                    self.jam().probe.abandoned();
                }
            }
            self.apply();
        }
    }
}

/// Run a script that has never run before, which `syspolicyd` checks before it starts (a
/// program it has seen is not checked again). It is a few bytes, so the check costs next to
/// nothing, and it is removed only once it has run: a file deleted while it is being checked
/// can crash `syspolicyd`, and one whose process was killed may still be in its queue. Those
/// are left for [`clear_old_probes`].
#[cfg(target_os = "macos")]
fn run_probe(dir: &Path, nonce: &str, give_up: impl FnMut() -> bool) -> std::io::Result<Ran> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("probe-{nonce}.sh"));
    std::fs::write(&path, format!("#!/bin/sh\n# {nonce}\nexit 0\n"))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    let mut cmd = std::process::Command::new(&path);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let ran = run_limited(&mut cmd, give_up);
    if !matches!(ran, Ok(Ran::GaveUp)) {
        let _ = std::fs::remove_file(&path);
    }
    ran
}

/// Remove the probe scripts an earlier daemon left, once they are too old to be under check.
#[cfg(target_os = "macos")]
fn clear_old_probes(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_millis() >= u128::from(GIVE_UP_MS));
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// What became of a child given a limit.
#[cfg(any(target_os = "macos", all(test, unix)))]
#[derive(Debug)]
enum Ran {
    /// It ended by itself, with what it wrote to a piped stdout.
    Answered(std::process::ExitStatus, Vec<u8>),
    /// It was killed, and has gone.
    GaveUp,
}

/// A `ps` that was killed for taking too long.
#[cfg(target_os = "macos")]
struct GaveUp;

/// Start `cmd` and look at it until it ends. Once `give_up` says so it is killed through its
/// own handle, and this still returns only when it has gone, so the caller cannot start a
/// second one beside it. Nothing here blocks in a wait or a read, so a kill that does not take
/// effect at once is simply looked at again.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn run_limited(
    cmd: &mut std::process::Command,
    mut give_up: impl FnMut() -> bool,
) -> std::io::Result<Ran> {
    use std::io::Read;
    let mut child = cmd.spawn()?;
    // Drained beside the wait, so a long output cannot fill the pipe and stall the child.
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(mut out) = child.stdout.take() {
        start_thread("syspolicyd-read", move || {
            let mut buf = Vec::new();
            let _ = out.read_to_end(&mut buf);
            let _ = tx.send(buf);
        })?;
    } else {
        let _ = tx.send(Vec::new());
    }
    let mut nap = std::time::Duration::from_millis(1);
    let mut killed = false;
    loop {
        if let Some(status) = child.try_wait()? {
            if killed {
                return Ok(Ran::GaveUp);
            }
            let out = rx.recv_timeout(std::time::Duration::from_secs(5));
            return Ok(Ran::Answered(status, out.map_err(std::io::Error::other)?));
        }
        if !killed && give_up() {
            let _ = child.kill();
            killed = true;
        }
        std::thread::sleep(nap);
        nap = (nap * 2).min(std::time::Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ps_cpu_times_parse_in_each_shape() {
        assert_eq!(parse_cputime("   2:25.56"), Some(145.56));
        assert_eq!(parse_cputime("2530:40.50"), Some(2530.0 * 60.0 + 40.5));
        assert_eq!(parse_cputime("1:02:03"), Some(3723.0));
        assert_eq!(parse_cputime("2-01:00:00"), Some(2.0 * 86_400.0 + 3600.0));
        assert_eq!(parse_cputime(""), None);
        assert_eq!(parse_cputime("abc"), None);
        assert_eq!(parse_cputime("1:2:3:4"), None);
    }

    #[test]
    fn no_pid_for_three_samples_holds_new_compiles_and_agents_but_not_system_tools() {
        use mason_platform::process::hold_applies;
        use std::ffi::OsStr;
        let mut d = Down::default();
        assert!(!d.sample(false));
        assert!(!d.sample(false));
        assert!(d.sample(false), "the third missing sample holds");
        assert!(d.sample(false));
        assert!(hold_applies(OsStr::new("/Users/x/.cargo/bin/cargo")));
        assert!(hold_applies(OsStr::new("/Users/x/.local/bin/claude")));
        assert!(!hold_applies(OsStr::new("/usr/bin/git")));
        assert!(!hold_applies(OsStr::new("/bin/ps")));
        assert!(!hold_applies(OsStr::new("/System/Library/x")));

        // Alive but stuck takes the same hold.
        let mut j = Jam::new(300);
        j.sampled(0, false, Some(20));
        assert!(!j.verdict(0).hold);
        assert!(j.ps.ask(5_000));
        let v = j.verdict(5_000 + ANSWER_LIMIT_MS);
        assert!(v.hold && v.stuck);
        assert_eq!(v.pct, Some(300), "the compile gate is closed too");
    }

    #[test]
    fn an_unanswered_sample_holds_and_one_slow_answer_does_not() {
        let mut j = Jam::new(300);
        assert!(j.ps.ask(0));
        assert!(!j.verdict(ANSWER_LIMIT_MS - 1).hold);
        j.sampled(ANSWER_LIMIT_MS - 1, false, Some(20));
        assert!(!j.verdict(ANSWER_LIMIT_MS).hold, "slow, but it answered");
        assert!(j.ps.ask(100_000));
        assert!(j.verdict(100_000 + ANSWER_LIMIT_MS).stuck);
    }

    #[test]
    fn a_request_given_up_on_stays_stuck_until_three_normal_answers() {
        let mut j = Jam::new(300);
        assert!(j.ps.ask(0));
        assert!(!j.ps.overdue(GIVE_UP_MS - 1));
        assert!(j.ps.overdue(GIVE_UP_MS));
        assert!(j.verdict(GIVE_UP_MS).stuck);
        assert!(!j.ps.ask(GIVE_UP_MS), "not before it has gone");
        j.ps.given_up();
        let mut t = GIVE_UP_MS;
        assert!(j.verdict(t).stuck, "giving up is no answer");
        for left in (0..CLEAR_AFTER).rev() {
            t += 5_000;
            assert!(j.ps.ask(t), "the next one may start");
            j.sampled(t, false, Some(20));
            assert_eq!(j.verdict(t).stuck, left > 0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_overdue_child_is_killed_and_a_prompt_one_is_read() {
        use std::process::{Command, Stdio};
        let mut c = Command::new("/bin/sleep");
        c.arg("30").stdout(Stdio::piped());
        assert!(matches!(run_limited(&mut c, || true), Ok(Ran::GaveUp)));
        let mut c = Command::new("/bin/echo");
        c.arg("here").stdout(Stdio::piped());
        match run_limited(&mut c, || false) {
            Ok(Ran::Answered(status, out)) => {
                assert!(status.success());
                assert_eq!(out, b"here\n");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_few_normal_answers_in_a_row_clear_a_jam() {
        let mut j = Jam::new(300);
        j.ps.ask(0);
        assert!(j.verdict(ANSWER_LIMIT_MS).stuck);
        let mut t = 300_000;
        j.sampled(t, false, Some(20)); // the hung one comes back at last
        let mut answer = |j: &mut Jam, took: u64| {
            t += 5_000;
            assert!(j.ps.ask(t));
            t += took;
            j.sampled(t, false, Some(20));
            j.verdict(t).stuck
        };
        assert!(answer(&mut j, 0));
        assert!(answer(&mut j, 0));
        assert!(
            answer(&mut j, NORMAL_ANSWER_MS + 1),
            "a slow one starts the count again"
        );
        assert!(answer(&mut j, 0));
        assert!(answer(&mut j, 0));
        assert!(!answer(&mut j, 0));
    }

    /// 2026-12-30: `syspolicyd` at 470% answered about one check in 4.5 minutes, and `ps`
    /// went on answering.
    #[test]
    fn a_new_script_that_does_not_start_is_a_jam_although_ps_answers() {
        let mut j = Jam::new(300);
        let sample = |j: &mut Jam, t: u64, pct: u32| {
            j.ps.ask(t);
            j.sampled(t, false, Some(pct));
        };
        sample(&mut j, 0, 470);
        assert!(!j.start_probe(SUSPECT_FOR_MS - 1), "one busy spell");
        assert!(j.start_probe(SUSPECT_FOR_MS));
        let late = SUSPECT_FOR_MS + ANSWER_LIMIT_MS;
        sample(&mut j, late, 470);
        assert!(j.verdict(late).stuck);
        assert!(
            !j.start_probe(late + 10 * PROBE_EVERY_MS),
            "only one probe is ever outstanding"
        );
        assert!(j.ps.ask(late));
        assert!(!j.ps.ask(late + 5_000), "and only one ps");
        j.sampled(late + 5_000, false, Some(470));

        // It recovers: the CPU falls, and probes go on until enough start promptly.
        let mut t = 400_000;
        j.probe.answered(t);
        sample(&mut j, t, 5);
        for left in (0..CLEAR_AFTER).rev() {
            assert!(j.verdict(t).stuck);
            t += PROBE_STUCK_EVERY_MS;
            assert!(j.start_probe(t));
            j.probe.answered(t + 100);
            assert_eq!(j.verdict(t + 100).stuck, left > 0);
        }
        assert!(
            !j.start_probe(t + 10 * PROBE_EVERY_MS),
            "no probe while quiet"
        );
    }

    #[test]
    fn no_probe_while_quiet_or_down_and_a_prompt_one_raises_nothing() {
        let mut j = Jam::new(300);
        j.sampled(0, false, Some(299));
        assert!(!j.start_probe(SUSPECT_FOR_MS));
        j.sampled(0, true, Some(470));
        assert!(!j.start_probe(SUSPECT_FOR_MS), "missing is the other hold");
        j.sampled(0, false, Some(470));
        assert!(j.start_probe(SUSPECT_FOR_MS));
        j.probe.answered(SUSPECT_FOR_MS + 100);
        assert!(!j.verdict(10 * ANSWER_LIMIT_MS).hold);
        assert!(!j.start_probe(SUSPECT_FOR_MS + PROBE_EVERY_MS - 1));
        assert!(j.start_probe(SUSPECT_FOR_MS + PROBE_EVERY_MS));
    }

    #[test]
    fn a_jam_alerts_while_it_lasts_and_once_more_when_it_clears() {
        let keys = |held, s: Status, now| -> Vec<String> {
            alerts_from(held, s, now).into_iter().map(|a| a.0).collect()
        };
        let mut s = Status::default();
        assert!(keys(false, s, 0).is_empty());
        assert_eq!(keys(true, s, 0), ["syspolicyd_down"]);
        s.set(10, true);
        s.set(20, true);
        assert_eq!(keys(true, s, 20), ["syspolicyd_stuck"]);
        s.set(30, false);
        s.set(40, false);
        assert_eq!(keys(false, s, 40), ["syspolicyd_unstuck"]);
        assert!(keys(false, s, 30 + CLEARED_ALERT_MS).is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_dropped_samplers_threads_end() {
        let dir = tempfile::tempdir().unwrap();
        let mut threads = Vec::new();
        let sampler = Sampler::start(dir.path(), 300, |t| threads.push(t));
        assert_eq!(threads.len(), 3);
        drop(sampler);
        // Bounded so a regression fails instead of hanging; no duration is asserted.
        for _ in 0..600 {
            if threads.iter().all(JoinHandle::is_finished) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(
            threads.iter().all(JoinHandle::is_finished),
            "a thread outlived its sampler"
        );
    }

    #[test]
    fn a_returning_pid_releases_the_hold_at_once() {
        let mut d = Down::default();
        for _ in 0..5 {
            d.sample(false);
        }
        assert!(!d.sample(true));
        assert!(!d.sample(false), "the count starts again");
    }

    #[test]
    fn the_pid_is_found_by_its_command_name_only() {
        let out = "    1 /sbin/launchd\n  325 /usr/libexec/syspolicyd\n  400 /usr/bin/syspolicyd-helper\n";
        assert_eq!(find_pid(out), Some(325));
        assert_eq!(find_pid("  9 syspolicyd\n"), Some(9));
        assert_eq!(find_pid("  9 /usr/libexec/notsyspolicyd\n"), None);
        assert_eq!(find_pid(""), None);
    }

    #[test]
    fn the_reading_is_cores_in_percent_and_held_for_a_while() {
        let mut m = Meter::default();
        m.add(0, 100.0);
        assert_eq!(m.reading(0), None, "one sample is no interval");
        m.add(5_000, 135.0); // 35 CPU s in 5 s: seven cores
        assert_eq!(m.reading(5_000), Some(700));
        m.add(10_000, 135.5); // quiet now
        assert_eq!(
            m.reading(10_000),
            Some(700),
            "a busy interval keeps counting for HOLD_MS"
        );
        // The seven-core interval has aged out; the quiet one (0.5 s in 5 s) is the busiest left.
        m.add(5_000 + HOLD_MS + 1, 136.0);
        assert_eq!(m.reading(5_000 + HOLD_MS + 1), Some(10));
    }

    #[test]
    fn a_restarted_or_lost_process_starts_a_new_interval() {
        let mut m = Meter::default();
        m.add(0, 500.0);
        m.add(5_000, 2.0); // restarted: its CPU time went back to near 0
        assert_eq!(m.reading(5_000), None);
        m.add(10_000, 7.0);
        assert_eq!(m.reading(10_000), Some(100));
        m.lost();
        m.add(15_000, 1_000.0);
        assert_eq!(
            m.reading(15_000),
            Some(100),
            "no interval spans the gap after `lost`"
        );
    }
}
