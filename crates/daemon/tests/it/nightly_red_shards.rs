// SPDX-License-Identifier: GPL-3.0-or-later

//! Red exit shards of the nightly full-ci (#25): a log cut off by the time limit names no failing
//! script, yet must still record one signature so the shard can be ticketed.

use mason_core::full_test::{red_groups, red_signatures, RedJob};

#[test]
fn a_cancelled_shard_names_the_script_it_stopped_in() {
    let v = red_signatures(include_str!("fixtures/nightly_red/cancelled.log"));
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(
        v[0].starts_with("shard red: ") && v[0].contains("s1779"),
        "{v:?}"
    );
}

#[test]
fn an_out_of_time_shard_says_so() {
    let v = red_signatures(include_str!("fixtures/nightly_red/out_of_time.log"));
    assert_eq!(v, ["shard red: s3 not run: out of time"]);
}

#[test]
fn a_shard_that_names_its_failures_keeps_them_and_gets_no_fallback() {
    let v = red_signatures(include_str!("fixtures/nightly_red/named.log"));
    assert!(!v.is_empty());
    assert!(v.iter().all(|s| !s.starts_with("shard red:")), "{v:?}");
}

#[test]
fn the_fallback_is_not_a_rerun_target() {
    let job = RedJob {
        workflow: "full-ci".into(),
        job: "exit-scripts".into(),
        group: "exit-scripts".into(),
        signatures: red_signatures(include_str!("fixtures/nightly_red/cancelled.log")),
        ticket: None,
    };
    assert!(red_groups(&[job], &["mason-core".to_string()]).is_empty());
}
