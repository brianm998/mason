// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #1962: the follow-up run of the exit scripts gets only what is left. The real runner
//! (scripts/run-changed-exit-scripts.sh) is started as the daemon starts the follow-up, with
//! `MASON_EXIT_ONLY` naming the scripts the first run left (some deferred cargo-only ones the
//! cargo suite did not answer, some not run, one red); it runs those and no other, one line each.
//! The merge of its lines into the first run's results is covered by unit tests in suites.rs.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn scripts_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts")
}

#[test]
fn the_follow_up_runs_only_the_scripts_it_is_given_once_each() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(d)
        .status()
        .unwrap()
        .success());
    fs::create_dir_all(d.join("scripts/exit")).unwrap();
    for f in ["run-changed-exit-scripts.sh", "cargo-only.sh"] {
        fs::copy(scripts_dir().join(f), d.join("scripts").join(f)).unwrap();
    }
    // The first run's leftovers: s10-s12 deferred and unanswered, s30-s31 not run, s40 red.
    // s1 and s2 passed in the first run and are not in the list.
    for n in [1, 2, 10, 11, 12, 30, 31, 40] {
        fs::write(
            d.join(format!("scripts/exit/s{n}.sh")),
            format!("#!/bin/sh\necho ran s{n} >> \"$RAN_LOG\"\nexit 0\n"),
        )
        .unwrap();
    }
    let ran_log = d.join("ran.log");
    let only = [10, 11, 12, 30, 31, 40]
        .iter()
        .map(|n| format!("scripts/exit/s{n}.sh"))
        .collect::<Vec<_>>()
        .join(" ");
    let out = Command::new("bash")
        .arg(d.join("scripts/run-changed-exit-scripts.sh"))
        .current_dir(d)
        .env("MASON_EXIT_ONLY", only)
        .env("RAN_LOG", &ran_log)
        .env_remove("MASON_EXIT_SHARD")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let mut ran: Vec<String> = fs::read_to_string(&ran_log)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    ran.sort();
    assert_eq!(
        ran,
        ["s10", "s11", "s12", "s30", "s31", "s40"].map(|n| format!("ran {n}"))
    );
    for n in ["s10", "s11", "s12", "s30", "s31", "s40"] {
        let lines = text.lines().filter(|l| *l == format!("PASS {n}")).count();
        assert_eq!(lines, 1, "{n} once: {text}");
    }
    assert!(
        !text.contains("PASS s1\n") && !text.contains("PASS s2\n"),
        "{text}"
    );
}
