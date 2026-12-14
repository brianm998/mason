// SPDX-License-Identifier: GPL-3.0-or-later
//! Which monitors are connected and which of them a coming update would lock out (#2547).
//!
//! The daemon notes each monitor's client name, build commit and protocol when it says hello.
//! An update whose target serves a higher `MIN_PROTOCOL` than a connected monitor speaks would
//! refuse that monitor after the takeover, so `mason update status` and the monitor's notice say
//! so beforehand. This never holds an update. Nothing here decides who may connect.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// One connected monitor, as its hello described it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub client: String,
    pub version: String,
    pub protocol: u32,
}

/// The connected monitors, by connection number.
#[derive(Clone, Default)]
pub struct Registry(Arc<Mutex<BTreeMap<u64, Seen>>>);

/// Removes its monitor from the registry when the connection ends.
pub struct Token(Registry, u64);

impl Drop for Token {
    fn drop(&mut self) {
        self.0
             .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.1);
    }
}

impl Registry {
    /// Note a monitor; keep the token for as long as it is connected.
    pub fn add(&self, id: u64, seen: Seen) -> Token {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, seen);
        Token(self.clone(), id)
    }

    pub fn all(&self) -> Vec<Seen> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }
}

/// `PROTOCOL` as `crates/protocol/src/lib.rs` of some commit declares it.
pub fn protocol_in(src: &str) -> Option<u32> {
    src.lines().find_map(|l| {
        let rest = l.trim().strip_prefix("pub const PROTOCOL: u32 =")?;
        rest.trim().trim_end_matches(';').trim().parse().ok()
    })
}

/// The oldest protocol a daemon of protocol `p` serves (the rule in `mason_protocol`).
pub fn min_protocol_of(p: u32) -> u32 {
    if p > 1 {
        p - 1
    } else {
        1
    }
}

/// The lines for the monitors a daemon of protocol `target` would refuse.
pub fn lockout_lines(seen: &[Seen], target: u32) -> Vec<String> {
    let min = min_protocol_of(target);
    let mut out = vec![];
    for s in seen.iter().filter(|s| s.protocol < min) {
        let v: String = s.version.chars().take(8).collect();
        out.push(format!(
            "this update will lock out a connected monitor ({} {v}, protocol {}; the new daemon serves {min} to {target}): update the monitor first",
            s.client, s.protocol
        ));
    }
    out.sort();
    out.dedup();
    out
}

/// The lockout lines for an update to `target`, read from the target's own protocol file in the
/// runtime mirror. Empty when the target cannot be read: a missing answer is not a warning.
pub fn lines_for(d: &crate::daemon::Daemon, target: &str) -> Vec<String> {
    let seen = d.monitors.all();
    if seen.is_empty() {
        return vec![];
    }
    let mirror = crate::update::Runtimes::new(&d.cfg.data_dir).mirror();
    let Ok(src) = mason_landing::git::run(
        &mirror,
        &["show", &format!("{target}:crates/protocol/src/lib.rs")],
    ) else {
        return vec![];
    };
    match protocol_in(&src) {
        Some(p) => lockout_lines(&seen, p),
        None => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(p: u32) -> Seen {
        Seen {
            client: "mason-monitor".into(),
            version: "0d882fdb6aaaa".into(),
            protocol: p,
        }
    }

    #[test]
    fn a_target_that_raises_min_protocol_locks_out_an_older_monitor() {
        let src = "/// x\npub const PROTOCOL: u32 = 4;\n";
        assert_eq!(protocol_in(src), Some(4));
        assert_eq!(min_protocol_of(4), 3);
        let l = lockout_lines(&[seen(2), seen(3)], 4);
        assert_eq!(l.len(), 1, "{l:?}");
        assert!(
            l[0].contains("lock out") && l[0].contains("0d882fdb"),
            "{l:?}"
        );
        assert!(lockout_lines(&[seen(3)], 4).is_empty());
        assert!(lockout_lines(&[seen(1)], 2).is_empty());
    }

    #[test]
    fn the_token_removes_the_monitor_when_dropped() {
        let r = Registry::default();
        let t = r.add(1, seen(2));
        assert_eq!(r.all().len(), 1);
        drop(t);
        assert!(r.all().is_empty());
    }
}
