// SPDX-License-Identifier: GPL-3.0-or-later

//! How long the pipeline was down (#1611, #3938).
//!
//! masond runs as a launch agent, which starts only at login. After a reboot with nobody at the
//! Mac, nothing ran for hours and nothing said so. The daemon touches `alive` in the data
//! directory every [`ALIVE_EVERY`]; at start, a boot time later than that last beat means the
//! Mac restarted while masond was not running, and the span from the last beat to now is written
//! to `downtime.log` (`from_ms to_ms boot_ms`, one line per reboot) and raised as an alert that
//! names the tasks which lost a step host in the window.
//!
//! A stop without a reboot (the boot is older than the last beat) is written the same way, with
//! `boot_ms` 0, when the last beat is more than [`STOPPED_AFTER_MS`] old; a shorter gap (an
//! update takeover) records nothing. The health check takes the recorded downtimes off the ages
//! it judges ([`down_within`]).

use crate::daemon::{now_ms, Daemon};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// How often the liveness file is written.
pub const ALIVE_EVERY: Duration = Duration::from_secs(30);

/// Entries kept in `downtime.log`.
const KEEP: usize = 200;

/// How long an entry stays an alert.
const ALERT_MS: u64 = 3_600_000;

/// A gap with no reboot longer than this is a downtime; a takeover is shorter.
const STOPPED_AFTER_MS: u64 = 5 * 60_000;

/// One downtime: the last beat, the start that ended it, and the boot that caused it (0: the Mac
/// did not restart).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub from_ms: u64,
    pub to_ms: u64,
    pub boot_ms: u64,
}

/// How much of `[from, now]` lies inside the downtimes; where entries overlap, once. Pure.
pub fn down_within(entries: &[Entry], from: u64, now: u64) -> u64 {
    let mut spans: Vec<(u64, u64)> = entries
        .iter()
        .map(|e| (e.from_ms.max(from), e.to_ms.min(now)))
        .filter(|(a, b)| a < b)
        .collect();
    spans.sort_unstable();
    let (mut total, mut counted_to) = (0, 0);
    for (a, b) in spans {
        total += b.saturating_sub(a.max(counted_to));
        counted_to = counted_to.max(b);
    }
    total
}

/// The time from `from` to `now` in which masond ran: the age a stuck rule judges. Pure.
pub fn age_up(entries: &[Entry], from: u64, now: u64) -> u64 {
    now.saturating_sub(from)
        .saturating_sub(down_within(entries, from, now))
}

/// The length of the downtime, if the Mac booted after the last beat. Pure.
pub fn downtime_ms(boot_ms: u64, last_alive_ms: u64, now_ms: u64) -> Option<u64> {
    (boot_ms > last_alive_ms && now_ms >= last_alive_ms).then(|| now_ms - last_alive_ms)
}

fn alive_path(dir: &Path) -> std::path::PathBuf {
    dir.join("alive")
}

fn log_path(dir: &Path) -> std::path::PathBuf {
    dir.join("downtime.log")
}

/// Write the liveness beat (temp file, then rename).
pub fn beat(dir: &Path, now_ms: u64) {
    let tmp = dir.join("alive.tmp");
    if std::fs::write(&tmp, now_ms.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, alive_path(dir));
    }
}

/// The entries of `downtime.log`, oldest first.
pub fn entries(dir: &Path) -> Vec<Entry> {
    let text = std::fs::read_to_string(log_path(dir)).unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let mut n = l.split_whitespace().map(|w| w.parse::<u64>().ok());
            Some(Entry {
                from_ms: n.next()??,
                to_ms: n.next()??,
                boot_ms: n.next()??,
            })
        })
        .collect()
}

/// Compare the last beat with the boot time and `now_ms`, and append one entry if the Mac
/// rebooted in between or the beat is more than [`STOPPED_AFTER_MS`] old. A boot or a beat
/// already recorded is not recorded again. Returns the new entry.
pub fn record(dir: &Path, boot_ms: Option<u64>, now_ms: u64) -> Option<Entry> {
    let last: u64 = std::fs::read_to_string(alive_path(dir))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let reboot = boot_ms.filter(|b| downtime_ms(*b, last, now_ms).is_some());
    if reboot.is_none() && now_ms.saturating_sub(last) <= STOPPED_AFTER_MS {
        return None;
    }
    let boot_ms = reboot.unwrap_or(0);
    let mut all = entries(dir);
    if all
        .iter()
        .any(|e| e.from_ms == last || (boot_ms > 0 && e.boot_ms == boot_ms))
    {
        return None;
    }
    let e = Entry {
        from_ms: last,
        to_ms: now_ms,
        boot_ms,
    };
    all.push(e);
    let skip = all.len().saturating_sub(KEEP);
    let text: String = all[skip..]
        .iter()
        .map(|e| format!("{} {} {}\n", e.from_ms, e.to_ms, e.boot_ms))
        .collect();
    std::fs::write(log_path(dir), text).ok()?;
    Some(e)
}

/// Check once at start, then write the first beat.
pub fn on_start(d: &Arc<Daemon>) {
    let dir = &d.cfg.data_dir;
    let now = now_ms();
    let boot = if cfg!(target_os = "macos") {
        crate::reboot::command("/usr/sbin/sysctl", &["-n", "kern.boottime"])
            .and_then(|t| crate::reboot::parse_boottime(&t))
            .map(|s| s * 1000)
    } else {
        None
    };
    if let Some(e) = record(dir, boot, now) {
        tracing::warn!("{}", summary(&e));
    }
    beat(dir, now);
}

/// Write the beat every [`ALIVE_EVERY`].
pub fn spawn(d: &Arc<Daemon>) {
    crate::bg::spawn_loop(d, "alive", |weak| {
        crate::bg::sleep(ALIVE_EVERY);
        let Some(d) = weak.upgrade() else {
            return false;
        };
        beat(&d.cfg.data_dir, now_ms());
        true
    });
}

/// What happened in one entry, in one sentence.
fn summary(e: &Entry) -> String {
    let down = mason_core::progress_text::duration(e.to_ms - e.from_ms);
    let to = crate::hostloss::utc_text(e.to_ms);
    if e.boot_ms == 0 {
        format!(
            "masond was down for {down}: it did not run from {} until it started at {to}",
            crate::hostloss::utc_text(e.from_ms)
        )
    } else {
        format!(
            "masond was down for {down}: the Mac restarted at {} and masond did not run until it \
             started at {to}",
            crate::hostloss::utc_text(e.boot_ms)
        )
    }
}

/// The alert text of one entry; `tasks` are those that lost a step host in its window.
pub fn text(e: &Entry, tasks: &[u64]) -> String {
    let list = if tasks.is_empty() {
        "none".to_string()
    } else {
        tasks
            .iter()
            .map(|t| format!("#{t}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "{}. Tasks that lost a step host in that window: {list}",
        summary(e)
    )
}

/// How long after masond started a host seen gone still counts as lost in the restart: hosts
/// are checked after the start, not at it (#2009).
const SEEN_AFTER_MS: u64 = 3_600_000;

/// Whether a loss belongs to the downtime `e`: seen before masond started, or seen within an
/// hour after it with a last heartbeat before the boot (its report names this restart).
fn in_window(e: &Entry, r: &mason_store::HostLossRow) -> bool {
    r.lost_at_ms <= e.to_ms
        || (r.lost_at_ms <= e.to_ms + SEEN_AFTER_MS
            && r.detail.contains(&format!(
                "{}{} (boot time)",
                mason_step_host::registry::RESTART_MARK,
                mason_step_host::registry::clock(e.boot_ms)
            )))
}

/// The alerts for downtimes of the last hour: (key, kind, text).
pub fn alerts(d: &Daemon) -> Vec<(String, String, String)> {
    let since = now_ms().saturating_sub(ALERT_MS);
    entries(&d.cfg.data_dir)
        .into_iter()
        .filter(|e| e.to_ms >= since)
        .map(|e| {
            let mut tasks: Vec<u64> = d
                .store
                .host_losses_since(e.from_ms)
                .unwrap_or_default()
                .into_iter()
                .filter(|r| in_window(&e, r))
                .map(|r| r.task)
                .collect();
            tasks.sort_unstable();
            tasks.dedup();
            (
                format!("downtime:{}", e.from_ms),
                "downtime".into(),
                text(&e, &tasks),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_800_000_000_000;
    const H: u64 = 3_600_000;

    fn dir(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("mason-downtime-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn a_boot_after_the_last_beat_is_one_downtime_of_its_length() {
        let d = dir("one");
        beat(&d, T0);
        let e = record(&d, Some(T0 + H), T0 + 4 * H).unwrap();
        assert_eq!(e.to_ms - e.from_ms, 3 * H + H);
        assert_eq!(entries(&d), vec![e]);
        assert_eq!(downtime_ms(T0 + H, T0, T0 + 4 * H), Some(4 * H));
    }

    #[test]
    fn a_plain_restart_or_a_repeat_records_nothing() {
        let d = dir("none");
        beat(&d, T0 + 2 * H);
        let soon = T0 + 2 * H + 60_000;
        assert_eq!(record(&d, Some(T0 + H), soon), None, "boot < beat");
        assert_eq!(record(&d, None, soon), None);
        let d2 = dir("repeat");
        assert_eq!(record(&d2, Some(T0 + H), T0 + 3 * H), None, "no beat file");
        beat(&d2, T0);
        assert!(record(&d2, Some(T0 + H), T0 + 3 * H).is_some());
        assert_eq!(record(&d2, Some(T0 + H), T0 + 4 * H), None);
        assert_eq!(entries(&d2).len(), 1);
    }

    #[test]
    fn a_long_gap_without_a_reboot_is_recorded() {
        let d = dir("stopped");
        beat(&d, T0 + 2 * H);
        let e = record(&d, Some(T0 + H), T0 + 3 * H).unwrap();
        assert_eq!((e.from_ms, e.to_ms, e.boot_ms), (T0 + 2 * H, T0 + 3 * H, 0));
        assert_eq!(record(&d, Some(T0 + H), T0 + 4 * H), None, "same beat");
        beat(&d, T0 + 5 * H);
        assert!(record(&d, None, T0 + 6 * H).is_some(), "a second stop");
        assert_eq!(entries(&d).len(), 2);
        let t = text(&e, &[]);
        assert!(t.contains("did not run") && !t.contains("restarted"), "{t}");
    }

    #[test]
    fn a_takeover_gap_is_not_recorded() {
        let d = dir("takeover");
        beat(&d, T0);
        assert_eq!(record(&d, Some(T0 - H), T0 + STOPPED_AFTER_MS), None);
        assert!(entries(&d).is_empty());
    }

    #[test]
    fn the_overlap_of_a_span_with_downtimes_is_counted_once() {
        let e = |from_ms, to_ms| Entry {
            from_ms,
            to_ms,
            boot_ms: 0,
        };
        let downs = [e(50, 80), e(10, 30), e(20, 40), e(25, 28), e(200, 300)];
        assert_eq!(down_within(&downs, 0, 100), 60);
        assert_eq!(down_within(&downs, 15, 60), 35);
        assert_eq!(down_within(&downs, 90, 100), 0);
        assert_eq!(down_within(&downs, 100, 90), 0);
        assert_eq!(age_up(&downs, 0, 100), 40);
    }
}
