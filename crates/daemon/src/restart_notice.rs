// SPDX-License-Identifier: GPL-3.0-or-later

//! Telling the monitors, just before a planned restart, that masond is going away on purpose,
//! why, and about how long it will take (task 2987). Every WebSocket session subscribes to
//! [`Daemon::restart_bus`], sends the frame and counts itself in [`Daemon::restart_acks`]; the
//! announcer waits until every session has, or a bound runs out, before the exec or the exit.
//! A crash announces nothing, so it still looks like a crash.

use crate::daemon::{now_ms, Daemon};
use std::sync::atomic::Ordering;
use std::time::Duration;

/// The longest the announcer waits for the sessions to flush the frame.
pub const FLUSH_BOUND: Duration = Duration::from_secs(2);

/// What the monitors are told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    /// `update`, `restart` or `stop`.
    pub reason: String,
    /// The new build's hash for an update; may be empty.
    pub to: String,
    pub expected_back_ms: u64,
    pub planned_downtime_ms: u64,
}

/// The notice for a restart at `now`, given the recorded takeovers.
pub fn notice_at(
    reason: &str,
    to: &str,
    rows: &[mason_store::TakeoverRow],
    now: u64,
) -> Notice {
    let down = crate::takeover_cost::expected_downtime_ms(rows);
    Notice {
        reason: reason.into(),
        to: to.into(),
        expected_back_ms: now + down,
        planned_downtime_ms: down,
    }
}

/// Hand the notice to every session; how many there are to wait for.
fn publish(d: &Daemon, reason: &str, to: &str) -> usize {
    let rows = d.store.takeovers(10).unwrap_or_default();
    let n = notice_at(reason, to, &rows, now_ms());
    d.restart_acks.store(0, Ordering::SeqCst);
    d.restart_bus.send(std::sync::Arc::new(n)).unwrap_or(0)
}

/// Whether `sessions` sessions have all sent the frame.
fn flushed(d: &Daemon, sessions: usize) -> bool {
    d.restart_acks.load(Ordering::SeqCst) >= sessions
}

/// Announce a restart and wait (at most `bound`) until every session has sent it. For a thread
/// that may block, such as the takeover's. Returns how many sessions were told.
pub fn announce(d: &Daemon, reason: &str, to: &str, bound: Duration) -> usize {
    let n = publish(d, reason, to);
    let end = std::time::Instant::now() + bound;
    while !flushed(d, n) && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    n
}

/// [`announce`] for the event loop.
pub async fn announce_async(d: &Daemon, reason: &str, to: &str, bound: Duration) -> usize {
    let n = publish(d, reason, to);
    let end = tokio::time::Instant::now() + bound;
    while !flushed(d, n) && tokio::time::Instant::now() < end {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notice_is_due_back_after_the_estimate() {
        let n = notice_at("update", "abc", &[], 1_000);
        assert_eq!(n.planned_downtime_ms, 30_000);
        assert_eq!(n.expected_back_ms, 31_000);
        assert_eq!(n.to, "abc");
    }
}
