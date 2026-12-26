// SPDX-License-Identifier: GPL-3.0-or-later

//! #2873: when the node part of a split check gives back finished shards and the ones it did not
//! finish (`SplitRun::unstarted`), only those go to GitHub and the finished results are kept.
//! The node and GitHub are fakes; `execute_split` itself is covered by the `hand_over` unit test.
//! No duration is asserted.

use mason_daemon::node_split::{
    merge_hosts, only_time_ran_out, plan, run_node_alone, run_planned, split, Budget, HostRun,
    Open, SplitRun,
};
use mason_daemon::remote::{spec_for, Fail, Finished, Outcome, Part, RunSpec};
use std::sync::Mutex;
use std::time::Duration;

fn finished(shards: &[u32], red: &[u32]) -> Finished {
    Finished {
        code: i32::from(!red.is_empty()),
        signal: 0,
        output: String::new(),
        timed_out: false,
        stop: None,
        ran_ms: Some(1000),
        phase: None,
        run_s: None,
        timeout_min: None,
        platform: None,
        ran_on: String::new(),
        parts: shards
            .iter()
            .map(|n| Part {
                shard: *n,
                listed: 0,
                code: i32::from(red.contains(n)),
                signal: 0,
                output: if red.contains(n) {
                    format!("test failing_in_{n} FAILED\n")
                } else {
                    format!("shard {n}\n")
                },
                run_s: 1,
                build_s: 0,
            })
            .collect(),
        missing: vec![],
    }
}

fn drive(red: &[u32]) -> (Vec<Vec<u32>>, Result<Outcome, Fail>) {
    let p = plan(4, 4, Some(100));
    let calls = Mutex::new(vec![]);
    let r = run_planned(
        &p,
        "node n1",
        &|_s: &[u32]| {
            Ok(SplitRun {
                outcome: Outcome::Done(finished(&[1, 2], red)),
                unstarted: vec![3, 4],
            })
        },
        &|o: &Open, _stop: &(dyn Fn() -> bool + Sync)| {
            let s = &o.claim()[..];
            calls.lock().unwrap().push(s.to_vec());
            Ok(Outcome::Done(finished(s, &[])))
        },
        None,
    );
    (calls.into_inner().unwrap(), r)
}

#[test]
fn finished_node_shards_are_kept_and_only_the_rest_run_on_github() {
    let (calls, r) = drive(&[]);
    let Ok(Outcome::Done(f)) = r else {
        panic!("the check should answer")
    };
    let mut ran: Vec<u32> = calls.concat();
    ran.sort_unstable();
    assert_eq!(ran, vec![3, 4], "no shard runs twice");
    assert_eq!(f.code, 0);
    let order: Vec<u32> = f.parts.iter().map(|p| p.shard).collect();
    assert_eq!(order, vec![1, 2, 3, 4]);
    assert!(f.ran_on.contains("shard 1 on node n1"), "{}", f.ran_on);
    assert!(f.ran_on.contains("shard 4 on GitHub"), "{}", f.ran_on);
}

#[test]
fn a_red_finished_node_shard_still_fails_the_merged_check() {
    let (calls, r) = drive(&[2]);
    let Ok(Outcome::Done(f)) = r else {
        panic!("the check should answer")
    };
    assert_eq!(calls.concat().len(), 2);
    assert_ne!(f.code, 0);
    assert!(f.output.contains("failing_in_2"), "{}", f.output);
}

#[test]
fn an_environmental_node_failure_with_nothing_finished_is_still_the_checks() {
    let p = plan(4, 4, Some(100));
    let r = run_planned(
        &p,
        "node n1",
        &|_s: &[u32]| Err(Fail::Environmental("node gone".into())),
        &|_o: &Open, _stop: &(dyn Fn() -> bool + Sync)| Ok(Outcome::Done(finished(&[3, 4], &[]))),
        None,
    );
    assert!(matches!(r, Err(Fail::Environmental(_))));
}

/// With no GitHub, a one-slot share cut after shard 5 of 8 runs shards 6 to 8 as a new node job.
/// The cut is the fake node's answer, not elapsed time.
#[test]
fn a_cut_one_slot_share_without_github_takes_a_new_node_job() {
    const SC: &str = "python3 -I scripts/test-shard.py -- cargo test";
    let rs = spec_for(
        "p",
        "t1-check",
        None,
        "cargo test",
        Duration::from_secs(600),
        &[],
        "node",
        "tree",
    );
    let all = split(&rs, 8, SC, vec![], false);
    let calls = Mutex::new(vec![]);
    let budget = Budget::new(Duration::from_secs(600));
    let r = run_node_alone(
        "node n1",
        &all,
        1,
        8,
        SC,
        &budget,
        &|js: &[RunSpec], _w: usize| {
            let shards = js[0].only.clone();
            calls.lock().unwrap().push(shards.clone());
            let cut = shards.len() == 8;
            let mut o = String::from("mason-share: tests start\n");
            for n in shards.iter().filter(|n| !cut || **n <= 5) {
                let c = i32::from(*n == 2);
                if c == 1 {
                    o.push_str("mason-share: shard 2 begin\ntest in_two ... FAILED\n");
                } else {
                    o.push_str(&format!("mason-share: shard {n} begin\n"));
                }
                o.push_str(&format!("mason-share: shard {n} end {c}\n"));
            }
            let mut f = finished(&[], &[]);
            f.parts = vec![];
            f.output = o;
            f.code = 1;
            f.timed_out = cut;
            Ok(SplitRun {
                outcome: Outcome::Done(f),
                unstarted: vec![],
            })
        },
    )
    .unwrap();
    assert_eq!(
        calls.into_inner().unwrap(),
        vec![(1..=8).collect::<Vec<u32>>(), vec![6, 7, 8]]
    );
    let Outcome::Done(f) = r.outcome else {
        panic!("a result")
    };
    let order: Vec<u32> = f.parts.iter().map(|p| p.shard).collect();
    assert_eq!(order, (1..=8).collect::<Vec<u32>>());
    assert!(!f.timed_out);
    assert!(f.missing.is_empty());
    assert_ne!(f.code, 0, "the red in shard 2 stays red");
    assert!(f.output.contains("in_two"), "{}", f.output);
}

#[test]
fn shards_that_never_ran_are_no_result_only_when_nothing_failed() {
    let merged = |red: &[u32]| {
        merge_hosts(
            vec![HostRun {
                host: "node n1".into(),
                shards: vec![1, 2],
                f: finished(&[1, 2], red),
            }],
            &[3, 4],
        )
    };
    let green = merged(&[]);
    assert!(green.timed_out);
    assert_eq!(green.missing, vec![3, 4]);
    assert!(only_time_ran_out(&green.output), "{}", green.output);
    let red = merged(&[2]);
    assert!(!only_time_ran_out(&red.output), "{}", red.output);
}
