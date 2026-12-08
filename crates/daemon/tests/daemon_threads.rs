// SPDX-License-Identifier: GPL-3.0-or-later

//! The threads of a daemon end with it. The daemon `it` tests start one daemon per test inside
//! one process; when a dropped daemon's loops slept out their whole interval (minutes to hours)
//! before noticing it was gone, the threads piled up until `thread::spawn` failed with EAGAIN
//! on a macOS runner ("failed to spawn thread", nightly run 48024943419).
// Counts threads through /proc or `ps -M`: unix only.
#![cfg(unix)]

mod support;
use serde_json::json;
use support::*;

/// The threads of this process: one entry per thread under /proc on Linux; on macOS `ps -M`
/// prints a header line, then one line per thread. (`ps -M` on Linux means something else.)
fn threads() -> usize {
    if let Ok(d) = std::fs::read_dir("/proc/self/task") {
        return d.count();
    }
    std::process::Command::new("/bin/ps")
        .args(["-M", "-p", &std::process::id().to_string()])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map_or(0, |o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .count()
                .saturating_sub(1)
        })
}

#[test]
fn a_dropped_daemons_loops_end_without_waiting_out_their_intervals() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let before = threads();
    let d = s.start();
    let during = threads();
    // A daemon runs tens of loops and four-thread pools; the test only needs it to be plenty.
    assert!(
        during >= before + 10,
        "a daemon started {} threads",
        during.saturating_sub(before)
    );
    drop(d);
    // The slack covers what outlives a daemon on purpose (the libtest harness's own threads
    // and the process-wide samplers).
    wait_for("the dropped daemon's threads to end", 60, || {
        threads() <= before + 4
    });
}
