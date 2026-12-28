// SPDX-License-Identifier: GPL-3.0-or-later

//! Which store call holds a read connection, and how long a thread waited for one (s4251).
//!
//! A slow view used to leave no trace. The read pool notes who takes each connection, so a view
//! that took long can name the read that held one longest, and a read that holds one for more
//! than [`LONG_READ`] is logged with its call and thread.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A read that holds a connection for longer than this is logged.
const LONG_READ: Duration = Duration::from_secs(5);
/// Shorter holds are not remembered: there are thousands of them.
const REMEMBER: Duration = Duration::from_millis(50);
/// How many finished holds, and how many long reads, are remembered.
const KEPT: usize = 64;

/// One time a connection was held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hold {
    /// The store method, or the function whose closure read.
    pub call: String,
    pub thread: String,
    pub held: Duration,
}

/// What the reads of one piece of work cost on this thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadMeasure {
    /// Time spent waiting for a connection, added up.
    pub wait: Duration,
}

thread_local! {
    static MEASURE: Cell<Option<ReadMeasure>> = const { Cell::new(None) };
}

/// Run `f` and say what its reads on this thread cost. Nested calls measure their own part and
/// add it to the outer one.
pub fn measure_reads<T>(f: impl FnOnce() -> T) -> (T, ReadMeasure) {
    let outer = MEASURE.replace(Some(ReadMeasure::default()));
    let out = f();
    let own = MEASURE.replace(outer).unwrap_or_default();
    note_wait(own.wait);
    (out, own)
}

pub(crate) fn note_wait(wait: Duration) {
    if let Some(mut m) = MEASURE.get() {
        m.wait += wait;
        MEASURE.set(Some(m));
    }
}

/// `mason_store::Store::releases::{{closure}}` is `Store::releases`.
fn short(call: &str) -> String {
    let call = call.replace("::{{closure}}", "");
    let call = call.split('<').next().unwrap_or_default();
    let call = call.strip_prefix("mason_store::").unwrap_or(call);
    call.strip_prefix("mason_daemon::").unwrap_or(call).into()
}

struct Taken {
    call: &'static str,
    thread: String,
    since: Instant,
}

impl Taken {
    fn hold(&self, until: Instant) -> Hold {
        Hold {
            call: short(self.call),
            thread: self.thread.clone(),
            held: until.saturating_duration_since(self.since),
        }
    }
}

#[derive(Default)]
struct Inner {
    next: u64,
    held: HashMap<u64, Taken>,
    /// Finished holds of at least [`REMEMBER`], with when they ended.
    recent: VecDeque<(Instant, Hold)>,
    long: VecDeque<Hold>,
    /// [`LONG_READ`] unless a test changed it.
    limit: Option<Duration>,
}

#[derive(Default)]
pub(crate) struct ReadLog(Mutex<Inner>);

impl ReadLog {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn take(&self, call: &'static str) -> u64 {
        let taken = Taken {
            call,
            thread: std::thread::current()
                .name()
                .unwrap_or("unnamed")
                .to_string(),
            since: Instant::now(),
        };
        let mut g = self.lock();
        g.next += 1;
        let id = g.next;
        g.held.insert(id, taken);
        id
    }

    pub(crate) fn release(&self, id: u64) {
        let now = Instant::now();
        let long = {
            let mut g = self.lock();
            let Some(t) = g.held.remove(&id) else { return };
            let long = now.saturating_duration_since(t.since) > g.limit.unwrap_or(LONG_READ);
            if !long && now.saturating_duration_since(t.since) < REMEMBER {
                return;
            }
            let hold = t.hold(now);
            if g.recent.len() >= KEPT {
                g.recent.pop_front();
            }
            g.recent.push_back((now, hold.clone()));
            if long {
                if g.long.len() >= KEPT {
                    g.long.pop_front();
                }
                g.long.push_back(hold.clone());
            }
            long.then_some(hold)
        };
        if let Some(h) = long {
            tracing::warn!(
                "the store call {} on thread {} held a read connection for {:.1} s",
                h.call,
                h.thread,
                h.held.as_secs_f64()
            );
        }
    }

    pub(crate) fn longest_since(&self, since: Instant) -> Option<Hold> {
        let now = Instant::now();
        let g = self.lock();
        g.recent
            .iter()
            .filter(|(end, _)| *end >= since)
            .map(|(_, h)| h.clone())
            .chain(g.held.values().map(|t| t.hold(now)))
            .max_by_key(|h| h.held)
    }

    pub(crate) fn long_reads(&self) -> Vec<Hold> {
        self.lock().long.iter().cloned().collect()
    }

    pub(crate) fn set_long(&self, limit: Duration) {
        self.lock().limit = Some(limit);
    }
}
