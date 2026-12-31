// SPDX-License-Identifier: GPL-3.0-or-later
//! A step host launch waits while new processes are held (`syspolicyd` down or stuck). The
//! hold is process-wide, so this is a test binary of its own, with one test.
#![cfg(unix)]

use mason_platform::process::set_spawn_hold;
use mason_step_host::launcher::{spawn_host, SpawnOptions};
use std::time::Duration;

#[test]
fn a_held_launch_leaves_nothing_until_the_hold_lifts() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("h");
    let o = SpawnOptions::new(
        env!("CARGO_BIN_EXE_step-host"),
        &root,
        "held",
        &["/bin/sh", "-c", "exit 0"],
    );
    set_spawn_hold(true);
    let launch = std::thread::spawn(move || spawn_host(&o));
    // A busy machine can only make this pass when it should not, never fail.
    std::thread::sleep(Duration::from_millis(500));
    let started = root.exists();
    set_spawn_hold(false);
    launch.join().unwrap().expect("comes up once released");
    assert!(!started, "a held launch had already started");
}
