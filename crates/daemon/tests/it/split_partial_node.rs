// SPDX-License-Identifier: GPL-3.0-or-later

//! #2873: when the node part of a split check gives back finished shards and the ones it did not
//! finish (`SplitRun::unstarted`), only those go to GitHub and the finished results are kept.
//! The node and GitHub are fakes; `execute_split` itself is covered by the `hand_over` unit test.
//! No duration is asserted.

use mason_daemon::node_split::{plan, run_planned, Open, SplitRun};
use mason_daemon::remote::{Fail, Finished, Outcome, Part};
use std::sync::Mutex;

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
        &|_o: &Open, _stop: &(dyn Fn() -> bool + Sync)| {
            Ok(Outcome::Done(finished(&[3, 4], &[])))
        },
        None,
    );
    assert!(matches!(r, Err(Fail::Environmental(_))));
}
