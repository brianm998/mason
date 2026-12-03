// SPDX-License-Identifier: GPL-3.0-or-later

//! A cool-down after the Mac reset itself.
//!
//! When the owner's iMac Pro hangs, its T2 chip resets it ("macOS watchdog detected"). masond
//! comes back with the login session and, until now, put all its work straight back: on
//! 2026-11-17 the next reset came 28 and 54 minutes later, on 11-25 48 minutes later, and on
//! 2026-12-01 the Mac reset at 07:18, masond started work again at 07:22, and the Mac reset again
//! at 07:40. So when masond starts within [`COOLDOWN_MS`] of a boot that followed an unclean
//! end (no shutdown recorded between the last two boots), it pauses all work until
//! [`COOLDOWN_MS`] after that boot, as an ordinary pause the owner can lift (`mason resume`).
//! The boot handled is written to `unclean-boot` in the data directory, so a daemon restarted
//! later in the window, or after the owner lifted the pause, does not pause again.

use crate::daemon::{now_ms, Daemon};
use std::sync::Arc;

/// How long after an unclean boot work stays paused.
pub const COOLDOWN_MS: u64 = 30 * 60_000;

/// Who the pause names.
pub const OWNER: &str = "masond: the Mac restarted without shutting down; cooling down";

/// One `last reboot shutdown` entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Reboot,
    Shutdown,
}

/// The entries of `last reboot shutdown`, newest first. Pure.
pub fn parse_last(text: &str) -> Vec<Entry> {
    text.lines()
        .filter_map(|l| match l.split_whitespace().next() {
            Some("reboot") => Some(Entry::Reboot),
            Some("shutdown") => Some(Entry::Shutdown),
            _ => None,
        })
        .collect()
}

/// Whether the current boot followed an unclean end: the newest two entries are both boots,
/// with no shutdown recorded between them. A first boot (one entry) is not.
pub fn unclean(entries: &[Entry]) -> bool {
    matches!(entries, [Entry::Reboot, Entry::Reboot, ..])
}

/// The boot time in seconds from `sysctl -n kern.boottime` ("{ sec = 1796139602, usec = ... }").
pub fn parse_boottime(text: &str) -> Option<u64> {
    let rest = text.split("sec =").nth(1)?;
    rest.trim_start()
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// Until when to pause, if at all: the boot (`boot_s`) was unclean, is not the one already
/// handled, and its cool-down has not passed. Pure.
pub fn pause_until(boot_s: u64, now_ms: u64, unclean: bool, handled: Option<u64>) -> Option<u64> {
    let until = boot_s * 1000 + COOLDOWN_MS;
    (unclean && handled != Some(boot_s) && now_ms < until).then_some(until)
}

pub(crate) fn command(prog: &str, args: &[&str]) -> Option<String> {
    let o = std::process::Command::new(prog).args(args).output().ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Check once, at start, before any work is recovered or claimed.
pub fn on_start(d: &Arc<Daemon>) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let Some(boot_s) =
        command("/usr/sbin/sysctl", &["-n", "kern.boottime"]).and_then(|t| parse_boottime(&t))
    else {
        return;
    };
    let Some(last) = command("/usr/bin/last", &["reboot", "shutdown"]) else {
        return;
    };
    let marker = d.cfg.data_dir.join("unclean-boot");
    let handled = std::fs::read_to_string(&marker)
        .ok()
        .and_then(|t| t.trim().parse().ok());
    let now = now_ms();
    let Some(until) = pause_until(boot_s, now, unclean(&parse_last(&last)), handled) else {
        return;
    };
    let secs = until.saturating_sub(now).div_ceil(1000).max(1);
    match crate::attention::pause(d, "", "all", OWNER, secs) {
        Ok(()) => {
            let _ = std::fs::write(&marker, boot_s.to_string());
            tracing::warn!(
                "the Mac restarted without shutting down: all work paused for {} min to cool down \
                 (`mason resume` lifts it)",
                secs.div_ceil(60)
            );
        }
        Err(e) => tracing::warn!("cannot pause after an unclean restart: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // `last reboot shutdown` on the owner's Mac after the 2026-12-01 resets.
    const LAST: &str = "reboot time                                Tue Dec  1 07:40
reboot time                                Tue Dec  1 07:19
reboot time                                Thu Nov 26 11:56
reboot time                                Thu Nov 26 11:12
shutdown time                              Thu Nov 26 11:07
reboot time                                Wed Nov 25 09:05

wtmp begins Sun Nov  1 07:51:12 PST 2026
";

    #[test]
    fn two_boots_with_no_shutdown_between_are_an_unclean_restart() {
        let e = parse_last(LAST);
        assert_eq!(e.len(), 6);
        assert!(unclean(&e));
        // The 11:12 boot came after a shutdown: clean.
        assert!(!unclean(&e[3..]));
        assert!(!unclean(&[Entry::Reboot]));
        assert!(!unclean(&[]));
        assert!(!unclean(&[Entry::Shutdown, Entry::Reboot]));
    }

    #[test]
    fn the_boot_time_is_read_from_sysctl() {
        assert_eq!(
            parse_boottime("{ sec = 1796139602, usec = 84220 } Tue Dec  1 07:40:02 2026\n"),
            Some(1_796_139_602)
        );
        assert_eq!(parse_boottime("nothing"), None);
    }

    #[test]
    fn work_pauses_until_half_an_hour_after_an_unclean_boot_once() {
        let boot = 1_000;
        let at = |min: u64| boot * 1000 + min * 60_000;
        assert_eq!(pause_until(boot, at(3), true, None), Some(at(30)));
        assert_eq!(pause_until(boot, at(3), false, None), None, "clean");
        assert_eq!(pause_until(boot, at(30), true, None), None, "too late");
        assert_eq!(
            pause_until(boot, at(10), true, Some(boot)),
            None,
            "already handled: a restart, or the owner lifted it"
        );
        assert_eq!(
            pause_until(boot, at(10), true, Some(boot - 900)),
            Some(at(30)),
            "an earlier boot was handled, not this one"
        );
    }
}
