// SPDX-License-Identifier: GPL-3.0-or-later
//! A refresh a restart cut off goes on from its shards (#3091).

use mason_daemon::exitcov_job::resume;

#[test]
fn a_refresh_resumes_its_shards_after_a_restart() {
    let tip = "0123456789abcdef0123";
    // Wave 1 (shards 1-4) was pushed; 1-2 are collected, 3-4 are still running.
    let finished: std::collections::BTreeSet<usize> = [1, 2].into();
    let live: Vec<String> = (3..=4)
        .map(|i| format!("exitcov-0123456789ab-{i}"))
        .collect();
    let r = resume(tip, 8, &finished, &live);
    // Every wave-1 shard is accounted for, none is started again, and the later waves run.
    let mut all: Vec<usize> = r
        .collected
        .iter()
        .chain(&r.attach)
        .chain(&r.fresh)
        .copied()
        .collect();
    all.sort_unstable();
    assert_eq!(all, (1..=8).collect::<Vec<_>>());
    assert!(r.fresh.iter().all(|i| *i > 4), "{r:?}");
    assert_eq!(r.attach, vec![3, 4]);
}
