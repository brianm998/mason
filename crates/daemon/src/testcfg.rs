// SPDX-License-Identifier: GPL-3.0-or-later
//! The test config: the one place the daemon reads test-only hooks for its gates.
//!
//! A test or an exit script names a file in `MASON_TEST_CONFIG`; each line is `key=value`
//! (`#` starts a comment, the last line for a key wins, an unreadable or malformed line is
//! skipped). Keys:
//!
//! - `cpu_file`: a file holding the CPU percentage the compile gate reads.
//! - `disk_file`: a file of free space the disk floor reads (`name gb_free gb_total` per line).
//! - `disk_every_ms`: how often the volume is read.
//! - `host_grace_ms`: the host grace period before a host counts as lost.
//! - `launch_frozen_ms`: how long a launch may wait before it is called frozen.
//! - `adhoc_exit_start`: where ad-hoc exit numbers start.
//! - `run_stop_grace_ms`: how long a stopped `mason run` command has to end on SIGTERM.
//! - `update_plan_tick_ms`: how often the update planner looks again.
//! - `default_port`: the port taken when neither `--port` nor `daemon.toml` sets one.
//! - `s675_hold`: the test exit script s675 kills holds its blocking world until then.
//! - `store_sync`: `off` stops the store syncing its commits to disk (a test world's store is
//!   thrown away with it).
//!
//! The reader exists only in a build with the cargo feature `test-config` (off by default). A
//! production build answers `None` for every key and never looks at the environment or the file,
//! so a step's environment cannot set a gate there.

use std::path::PathBuf;
use std::str::FromStr;

/// Whether this build reads the test config at all.
pub const ENABLED: bool = cfg!(feature = "test-config");

/// The value of `key` in the test config, if this build reads one and the key is set.
pub fn get(key: &str) -> Option<String> {
    #[cfg(feature = "test-config")]
    {
        let path = std::env::var_os("MASON_TEST_CONFIG")?;
        let text = std::fs::read_to_string(path).ok()?;
        lookup(&text, key)
    }
    #[cfg(not(feature = "test-config"))]
    {
        let _ = key;
        None
    }
}

/// `key` as a path.
pub fn path(key: &str) -> Option<PathBuf> {
    get(key).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// `key` as a number; a value that does not parse counts as unset.
pub fn num<T: FromStr>(key: &str) -> Option<T> {
    get(key).and_then(|v| v.trim().parse().ok())
}

/// The last value `key` has in `text`.
#[cfg_attr(not(feature = "test-config"), allow(dead_code))]
fn lookup(text: &str, key: &str) -> Option<String> {
    let mut found = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == key {
                found = Some(v.trim().to_string());
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_line_for_a_key_wins() {
        let t = "cpu_file=/a\n# cpu_file=/c\ncpu_file = /b\n";
        assert_eq!(lookup(t, "cpu_file").as_deref(), Some("/b"));
    }

    #[test]
    fn a_missing_key_and_a_bad_line_are_unset() {
        let t = "no equals sign\nother=1\n";
        assert_eq!(lookup(t, "cpu_file"), None);
        assert_eq!(lookup(t, "other").as_deref(), Some("1"));
    }

    #[test]
    fn without_the_feature_nothing_is_read() {
        if !ENABLED {
            std::env::set_var("MASON_TEST_CONFIG", "/nonexistent");
            assert_eq!(get("cpu_file"), None);
        }
    }
}
