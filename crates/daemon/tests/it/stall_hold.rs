// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! The stall watcher and the heat shed (s1725): a suite's process tree held by a (fake) shed
//! for longer than `kill_after_s` is not killed when the hold ends; the suite finishes green.

use crate::support::*;
use mason_core::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[test]
fn a_tree_held_for_longer_than_kill_after_survives_the_end_of_the_hold() {
    let work = tempfile::tempdir().unwrap();
    let pid_file = work.path().join("pid");
    let script = work.path().join("t.sh");
    // Silent from the start: one pid line, then a single quiet sleep.
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho $$ > {p}.tmp; mv {p}.tmp {p}; sleep 5\n",
            p = pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let s = Scratch::new("true", happy_script());
    s.write_project("scratch", &script.display().to_string(), "kill_after_s = 4");
    let d = s.start_with(|c| c.watch_tick = Duration::from_millis(100));
    let t = file_task(&d, "Held by the shed");
    wait_for("the script to start", 120, || pid_file.exists());
    let pid: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    d.shed.hold_for_test(pid);
    wait_for("the watcher to spare the held tree", 120, || {
        d.stall_spared.load(Ordering::SeqCst) >= 1
    });
    d.shed.release_for_test();
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(d.stall_kills.load(Ordering::SeqCst), 0);
}
