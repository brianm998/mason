// SPDX-License-Identifier: GPL-3.0-or-later

//! The daemon test targets that stay beside `it`, each with the reason it cannot share a process
//! with the others (#2905). A new `crates/daemon/tests/*.rs` must be folded into `it` or added
//! here with its reason. This compares file names only.

use std::collections::BTreeSet;
use std::path::Path;

/// (file stem, why it stays apart)
const KEEP_APART: &[(&str, &str)] = &[
    ("daemon_threads", "counts the threads of its own process"),
    (
        "early_exit_demo",
        "its own target since s545; folding it into `it` would rename the test",
    ),
    ("exit_runner_budget", "std only, does not link the daemon"),
    (
        "fold_recheck_beats",
        "batch promote/beat state is process-wide, keyed by batch id",
    ),
    (
        "git_blips",
        "stub git on PATH, sets MASON_GIT, process-wide SERIAL and STUB",
    ),
    ("git_spawn", "std only, does not link the daemon"),
    ("holds", "in .mason/serial-tests.txt; SIGKILLs a child"),
    (
        "landing_member_passes",
        "sets the coverage map (covmap::set_dir), which a process has one of",
    ),
    (
        "landing_node",
        "sets MASON_NO_MDNS and MASON_NODE*; own WORLDS mutex",
    ),
    (
        "leaks",
        "counts every step host, agent and daemon process with ps",
    ),
    (
        "nodes",
        "sets MASON_NO_MDNS and MASON_NODE*; own WORLDS mutex",
    ),
    ("scheduling", "in .mason/serial-tests.txt"),
    (
        "since_picks",
        "sets the coverage map, which a process has one of",
    ),
    (
        "ssh_keys",
        "sets MASON_GITHUB_URL, MASON_GITHUB_SSH, MASON_SSH_ADD",
    ),
    (
        "stallwatch",
        "in .mason/serial-tests.txt; kills and stops processes",
    ),
    ("taskcache_own", "in .mason/serial-tests.txt"),
    ("wait_classes", "in .mason/serial-tests.txt"),
    (
        "world_slots",
        "tests the slot lock `it` holds; sets MASON_SLOTS_CHILD_DIR and friends",
    ),
];

#[test]
fn the_standalone_daemon_test_targets_are_the_documented_ones() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let found: BTreeSet<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    let listed: BTreeSet<String> = KEEP_APART.iter().map(|(n, _)| n.to_string()).collect();
    assert_eq!(
        found, listed,
        "fold a new standalone target into `it`, or list it in KEEP_APART with its reason"
    );
    assert!(KEEP_APART.iter().all(|(_, why)| !why.is_empty()));
}
