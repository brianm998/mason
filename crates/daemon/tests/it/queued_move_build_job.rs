// SPDX-License-Identifier: GPL-3.0-or-later

//! A sharded run whose `build` job compiles for a long time is being worked: it is not cancelled
//! as unpicked and moved to a node, so the suite is not split between a node and GitHub. Uses the
//! public pickup helpers and the move counter with injected states; no clock, no network.

use mason_adapters::github::ActionJob;
use mason_daemon::remote::{
    build_running, build_started, moves_of, note_move, phase_text_moved, NodeMove, MAX_MOVES,
};
use std::sync::Arc;
use std::time::Duration;

fn job(name: &str, status: &str) -> ActionJob {
    ActionJob {
        name: name.into(),
        status: status.into(),
        ..Default::default()
    }
}

#[test]
fn a_sharded_run_with_a_long_build_is_not_cancelled_and_split() {
    // Minute after minute of the build: the run jobs wait on it and stay queued.
    let compiling = vec![
        job("build", "in_progress"),
        job("run (0)", "queued"),
        job("run (1)", "queued"),
    ];
    assert!(build_running(&compiling), "the run is being worked");
    assert!(build_started(&compiling));
    // The build is done and the run jobs wait for runners: no move may throw its work away.
    let built = vec![job("build", "completed"), job("run (0)", "queued")];
    assert!(!build_running(&built));
    assert!(build_started(&built));
    // Nothing started: the run is unpicked and may be moved.
    let idle = vec![job("build", "queued"), job("run (0)", "queued")];
    assert!(!build_running(&idle) && !build_started(&idle));

    // A step is moved at most MAX_MOVES times, and says so.
    let dir = tempfile::tempdir().unwrap();
    let mv = NodeMove::new(
        "it-queued-move-build-job".into(),
        Duration::from_secs(1),
        dir.path().join("moves"),
        Arc::new(|| None),
    );
    for _ in 0..MAX_MOVES {
        note_move(&mv, "tree");
    }
    assert_eq!(moves_of(&mv, "tree"), MAX_MOVES);
    let text = phase_text_moved(&compiling, 2, 600_000, 0, moves_of(&mv, "tree"));
    assert!(text.ends_with("(moved 2 times)"), "{text}");
}
