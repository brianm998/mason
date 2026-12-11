// SPDX-License-Identifier: GPL-3.0-or-later
//! Timing history for the slowdown detector (task 2268): samples from the timing writers and
//! the daily pass, daily rollups and the change log, read back as written.

use mason_core::introspect::{rollups, TimingRollup, TimingSample};
use mason_store::Store;

fn sample(at: u64, series: &str, key: &str, value: u64) -> TimingSample {
    TimingSample {
        at,
        project: "star".into(),
        series: series.into(),
        key: key.into(),
        value,
    }
}

#[test]
fn the_timing_writers_keep_a_sample_past_their_own_caps() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("mason.db")).unwrap();
    for i in 0..12u64 {
        s.record_suite_time("star", "cargo", "run", 1000 + i, 100 + i)
            .unwrap();
    }
    s.record_placement_time("star", "cargo", "github", 5000, 700, false, 200)
        .unwrap();
    s.record_placement_time("star", "cargo", "n1", 4000, 0, false, 201)
        .unwrap();
    s.record_wait("star", "compile", 900, 300).unwrap();
    let all = s.timing_samples_between(0, 1000).unwrap();
    let of = |series: &str| all.iter().filter(|x| x.series == series).count();
    assert_eq!(
        of("suite_phase"),
        12,
        "suite_times keeps ten, the samples all"
    );
    assert_eq!(of("suite_run"), 2);
    assert_eq!(of("pickup"), 1, "only GitHub runs have a pickup delay");
    assert_eq!(of("wait"), 1);
    assert!(all.contains(&sample(200, "pickup", "cargo", 700)));
    assert!(all.contains(&sample(201, "suite_run", "cargo@n1", 4000)));
    assert!(all.contains(&sample(300, "wait", "compile", 900)));
    assert!(all.contains(&sample(111, "suite_phase", "cargo/run", 1011)));
}

#[test]
fn samples_rollups_and_changes_round_trip() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("mason.db")).unwrap();
    let rows = vec![
        (
            "step:test:1:10".to_string(),
            sample(10, "step", "test", 600),
        ),
        (
            "step:test:2:20".to_string(),
            sample(20, "step", "test", 900),
        ),
    ];
    assert_eq!(s.add_timing_samples(&rows).unwrap(), 2);
    assert_eq!(
        s.add_timing_samples(&rows).unwrap(),
        0,
        "a source is kept once"
    );
    let back = s.timing_samples_between(0, 100).unwrap();
    assert_eq!(back, vec![rows[0].1.clone(), rows[1].1.clone()]);

    let r = rollups(&back);
    s.put_timing_rollups(&r).unwrap();
    let got = s.timing_rollups_since(0).unwrap();
    assert_eq!(got, r);
    assert_eq!((got[0].n, got[0].sum, got[0].median), (2, 1500, 750));
    // A day written again replaces its row.
    let again = TimingRollup {
        n: 3,
        ..got[0].clone()
    };
    s.put_timing_rollups(std::slice::from_ref(&again)).unwrap();
    assert_eq!(s.timing_rollups_since(0).unwrap(), vec![again]);
    assert!(s.timing_rollups_since(1).unwrap().is_empty());

    assert_eq!(s.prune_timing_samples(15).unwrap(), 1);
    assert_eq!(s.timing_samples_between(0, 100).unwrap().len(), 1);

    s.note_change(50, "project_reload", "star: definition abc")
        .unwrap();
    s.note_change(500, "placement_mode", "remote").unwrap();
    let c = s.changes_between(0, 100).unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!((c[0].at, c[0].kind.as_str()), (50, "project_reload"));
}
