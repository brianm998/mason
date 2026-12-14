// SPDX-License-Identifier: GPL-3.0-or-later
//! The machine's local offset from UTC, for the text the daemon builds for the owner. The
//! pure formatting is `mason_core::local_time`; this is the part that asks the system.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const HOUR_S: u64 = 3600;

/// Parse `date +%z` output (`+0530`, `-0800`) into minutes.
pub(crate) fn parse_offset(out: &str) -> Option<i32> {
    let t = out.trim();
    if t.len() != 5 || !t.is_ascii() {
        return None;
    }
    let sign = match &t[..1] {
        "-" => -1,
        "+" => 1,
        _ => return None,
    };
    let (h, m) = (t[1..3].parse::<i32>().ok()?, t[3..5].parse::<i32>().ok()?);
    Some(sign * (h * 60 + m))
}

fn ask(secs: Option<u64>) -> i32 {
    let mut c = std::process::Command::new("/bin/date");
    if let Some(s) = secs {
        #[cfg(target_os = "macos")]
        c.arg("-r").arg(s.to_string());
        #[cfg(not(target_os = "macos"))]
        c.arg("-d").arg(format!("@{s}"));
    }
    c.arg("+%z");
    c.output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|t| parse_offset(&t))
        .unwrap_or(0)
}

/// The local offset from UTC in minutes now (`date +%z`); 0 if it cannot be read.
pub(crate) fn offset_min() -> i32 {
    ask(None)
}

/// The local offset in minutes at the instant `ms` (epoch ms), so a time on the other side of a
/// DST change is right. Cached per hour; 0 (UTC) when `date` cannot answer, as on Windows.
pub(crate) fn offset_min_at(ms: u64) -> i32 {
    static CACHE: OnceLock<Mutex<HashMap<u64, i32>>> = OnceLock::new();
    let hour = ms / 1000 / HOUR_S;
    let cache = CACHE.get_or_init(Default::default);
    if let Some(o) = cache.lock().ok().and_then(|c| c.get(&hour).copied()) {
        return o;
    }
    let o = ask(Some(hour * HOUR_S));
    if let Ok(mut c) = cache.lock() {
        if c.len() > 512 {
            c.clear();
        }
        c.insert(hour, o);
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_z_output_parses() {
        assert_eq!(parse_offset("+0000\n"), Some(0));
        assert_eq!(parse_offset("-0800"), Some(-480));
        assert_eq!(parse_offset("+0530"), Some(330));
        assert_eq!(parse_offset("garbage"), None);
        assert_eq!(parse_offset(""), None);
    }
}
