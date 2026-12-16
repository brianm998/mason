// SPDX-License-Identifier: GPL-3.0-or-later

//! A forming batch reports its assembly (task 2818): the daemon keeps what the landing crate
//! reports, shows it on the batch's line, and a batch is stuck only when nothing has moved for
//! the limit. The landing crate's tests (`parallel_resolve`) cover the resolvers themselves.

use mason_landing::batch::AsmProgress;

#[test]
fn assembly_progress_reads_as_the_batch_line_says() {
    let mut p = AsmProgress {
        total: 4,
        conflicts: 3,
        conflicts_done: 1,
        done: 2,
        running: vec![(3, "crates/daemon/src/lib.rs".into())],
    };
    assert_eq!(
        p.words(),
        "resolving conflicts: 1 of 3, now #3 (crates/daemon/src/lib.rs); merged 2 of 4"
    );
    p.running.push((4, "a.rs".into()));
    assert!(p.words().contains("and 1 more"), "{}", p.words());
}

#[test]
fn the_runs_of_a_batch_are_kept_for_its_detail() {
    let dir = tempfile::tempdir().unwrap();
    let run = |task: u64, outcome: &str| mason_landing::batch::ResolverRun {
        task,
        files: vec!["a.rs".into()],
        outcome: outcome.into(),
        ms: 1200,
        parallel: true,
    };
    mason_daemon::conflictagent::record_batch_runs(dir.path(), 7, &[run(1, "resolved")]);
    mason_daemon::conflictagent::record_batch_runs(dir.path(), 8, &[run(2, "timed-out")]);
    mason_daemon::conflictagent::record_batch_runs(dir.path(), 7, &[run(3, "audit-refused")]);
    let got = mason_daemon::conflictagent::batch_runs(dir.path(), 7);
    assert_eq!(
        got.iter()
            .map(|r| (r.task, r.outcome.as_str()))
            .collect::<Vec<_>>(),
        [(1, "resolved"), (3, "audit-refused")]
    );
    assert_eq!(got[0].files, ["a.rs"]);
    assert_eq!(got[0].ms, 1200);
}
