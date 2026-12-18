// SPDX-License-Identifier: GPL-3.0-or-later

//! #3114 (R1): the coverage maps' GitHub runs are named by the reconcile's records and hold the
//! runner units they use. Before, the reconcile cancelled the exit-script map's runs as "own run
//! no record names", and both maps pushed under a grant that held no units. No clock is read:
//! the grace and the time are passed as numbers.

use mason_daemon::cpu::FakeCpu;
use mason_daemon::remote::{
    named_run_ids, reconcile_plan, standing_record_roots, units_for, OwnJobs,
};
use mason_daemon::sched::Broker;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

fn write_record(dir: &Path, id: &str, run_id: u64) {
    std::fs::create_dir_all(dir).unwrap();
    let text = format!("ref=mason/run/p/{id}\nsha=abc\npushed_ms=1000\nrun_id={run_id}\n");
    std::fs::write(dir.join(format!("{id}.remote")), text).unwrap();
}

/// One reconcile pass over `run`, a live own run with 4 jobs out, long past the grace: the runs
/// the plan would cancel, given the records under `data_dir`.
fn cancelled_for(data_dir: &Path, run: u64) -> Vec<u64> {
    let roots = standing_record_roots(&data_dir.join("landing"), data_dir);
    let records = named_run_ids(&roots);
    let own = BTreeMap::from([(
        run,
        OwnJobs {
            repo: "o/mason".into(),
            running: 4,
            jobs_read: true,
            ..Default::default()
        },
    )]);
    let mut since = BTreeMap::new();
    // First sight at 0, then well past the grace.
    reconcile_plan(&[], &own, &records, &mut since, true, 1000, 0);
    reconcile_plan(&[], &own, &records, &mut since, true, 1000, 10_000_000).cancel
}

#[test]
fn a_coverage_map_run_is_named_by_the_reconcile_and_never_cancelled() {
    let t = tempfile::tempdir().unwrap();
    // Control: with no record the same run is cancelled.
    assert_eq!(cancelled_for(t.path(), 4101), vec![4101]);
    write_record(
        &t.path().join("covmap").join("remote"),
        "covmap-c65ac1628abc",
        4101,
    );
    assert!(cancelled_for(t.path(), 4101).is_empty());
}

#[test]
fn an_exit_map_run_is_named_by_the_reconcile_and_never_cancelled() {
    let t = tempfile::tempdir().unwrap();
    assert_eq!(cancelled_for(t.path(), 4202), vec![4202]);
    for i in 1..=4u64 {
        write_record(
            &t.path().join("exitcov").join("remote"),
            &format!("exitcov-c65ac1628abc-{i}"),
            4200 + i,
        );
    }
    for i in 1..=4u64 {
        assert!(cancelled_for(t.path(), 4200 + i).is_empty(), "shard {i}");
    }
}

#[test]
fn a_coverage_map_run_holds_one_unit_per_shard() {
    for shards in [1u32, 4, mason_daemon::covmap::MAX_SHARDS] {
        let g = mason_daemon::covmap::map_grant(shards);
        assert_eq!(g.units().get("gha").copied(), Some(shards));
        assert!(g.holds_for(&units_for("ubuntu-latest", shards)));
        assert!(!g.holds_for(&units_for("ubuntu-latest", shards + 1)));
    }
}

#[test]
fn an_exit_map_wave_is_adopted_at_its_size_after_a_restart() {
    use mason_daemon::exitcov_job::{hold_wave, wave_size};
    let t = tempfile::tempdir().unwrap();
    let hosts = t.path().join("hosts");
    let remote = t.path().join("exitcov").join("remote");
    // 24 shards, 10 runner units free: the wave is 10 wide; with 3 shards left it is 3.
    assert_eq!(wave_size(10, 24), 10);
    assert_eq!(wave_size(10, 3), 3);
    assert_eq!(wave_size(0, 24), 1);
    let wave: Vec<usize> = (0..wave_size(6, 24)).collect();
    let guards = hold_wave(&hosts, "p", "c65ac1628abcdef", &wave, 24, &remote);
    assert_eq!(guards.len(), 6);

    // A restart: a new broker reads the hold files.
    let dir = t.path().join("broker");
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = mason_daemon::sched::parse_resource_cfg("[pools]\ngha = 20\n").unwrap();
    let b = Broker::new(
        dir.join("locks"),
        dir.join("limits.kv"),
        &cfg,
        10,
        FakeCpu::new(0),
        &mason_daemon::providers::default_accounts(),
    )
    .unwrap();
    let holds = mason_daemon::remote::running_holds(&mason_daemon::remote::holds_dir(&hosts));
    assert_eq!(holds.len(), 6);
    b.adopt_remote(&holds);
    let total: u32 = b
        .adopted_remote_held()
        .iter()
        .map(|(_, _, _, u)| u.get("gha").copied().unwrap_or(0))
        .sum();
    assert_eq!(total, 6);
    let names: BTreeSet<String> = holds.iter().map(|h| h.key.clone()).collect();
    assert_eq!(names.len(), 6);
}
