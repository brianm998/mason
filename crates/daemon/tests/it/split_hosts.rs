// SPDX-License-Identifier: GPL-3.0-or-later

//! #2031: a check split into shards runs as many on the node as it has room for and the others on
//! GitHub, and the answer says where each ran. The node and GitHub are fakes (closures that
//! answer for the shards they are given); what is not run here is a real node job or a GitHub
//! run, which the two-daemon rig and the remote tests cover. No duration is asserted.

use mason_daemon::node_split::{plan, run_planned, Open, SplitRun};
use mason_daemon::remote::{Fail, Finished, Outcome, Part};
use std::sync::Mutex;

fn finished(shards: &[u32], timed_out: bool, out: &str) -> Finished {
    Finished {
        code: i32::from(timed_out),
        signal: 0,
        output: out.to_string(),
        timed_out,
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
                code: i32::from(timed_out),
                signal: 0,
                output: format!("{out}shard {n}\n"),
                run_s: 1,
                build_s: 0,
            })
            .collect(),
        missing: vec![],
    }
}

#[test]
fn eight_shards_on_a_node_of_width_two_run_two_there_and_six_on_github() {
    let p = plan(8, 2, Some(100));
    let on_node = Mutex::new(vec![]);
    let on_github = Mutex::new(vec![]);
    let r = run_planned(
        &p,
        "node n1",
        &|s: &[u32]| {
            on_node.lock().unwrap().extend(s.iter().copied());
            Ok(SplitRun {
                outcome: Outcome::Done(finished(s, false, "")),
                unstarted: vec![],
            })
        },
        &|o: &Open, _stop: &(dyn Fn() -> bool + Sync)| {
            let s = &o.claim()[..];
            on_github.lock().unwrap().extend(s.iter().copied());
            Ok(Outcome::Done(finished(s, false, "")))
        },
        None,
    );
    let Ok(Outcome::Done(f)) = r else {
        panic!("the check should answer")
    };
    assert_eq!(*on_node.lock().unwrap(), vec![1, 2]);
    assert_eq!(*on_github.lock().unwrap(), vec![3, 4, 5, 6, 7, 8]);
    assert_eq!(f.code, 0);
    assert_eq!(f.parts.len(), 8);
    assert!(f.ran_on.contains("shard 1 on node n1"), "{}", f.ran_on);
    assert!(f.ran_on.contains("shard 2 on node n1"), "{}", f.ran_on);
    for n in 3..=8 {
        assert!(
            f.ran_on.contains(&format!("shard {n} on GitHub")),
            "{}",
            f.ran_on
        );
    }
    // Outputs are in shard order whichever host ran them.
    let order: Vec<&str> = f.output.lines().collect();
    assert_eq!(order[0], "shard 1");
    assert_eq!(order[7], "shard 8");
}

#[test]
fn a_node_shard_with_no_result_sends_the_shards_not_yet_started_to_github() {
    // Width 2 of 4 shards, GitHub takes shards 3 and 4 at once; shard 1 on the node is cut off
    // with no result, so shard 2 is not started there and goes to GitHub too.
    let p = plan(4, 2, Some(100));
    let calls = Mutex::new(vec![]);
    let r = run_planned(
        &p,
        "node n1",
        &|s: &[u32]| {
            assert_eq!(s, [1, 2]);
            Ok(SplitRun {
                outcome: Outcome::Done(finished(&[1], true, "")),
                unstarted: vec![2],
            })
        },
        &|o: &Open, _stop: &(dyn Fn() -> bool + Sync)| {
            let s = &o.claim()[..];
            calls.lock().unwrap().push(s.to_vec());
            Ok(Outcome::Done(finished(s, false, "")))
        },
        None,
    );
    let Ok(Outcome::Done(f)) = r else {
        panic!("the check should answer")
    };
    let mut calls = calls.into_inner().unwrap();
    calls.sort();
    assert_eq!(calls, vec![vec![2], vec![3, 4]]);
    // The shard with no result is still the check's: it is timed out, with the others' results.
    assert!(f.timed_out);
    assert_eq!(f.parts.len(), 4);
    assert!(f.ran_on.contains("shard 2 on GitHub"), "{}", f.ran_on);
}

#[test]
fn a_github_failure_is_the_checks_and_stops_nothing_else_is_run() {
    let p = plan(4, 2, Some(100));
    let r = run_planned(
        &p,
        "node n1",
        &|s: &[u32]| {
            Ok(SplitRun {
                outcome: Outcome::Done(finished(s, false, "")),
                unstarted: vec![],
            })
        },
        &|_o: &Open, _stop: &(dyn Fn() -> bool + Sync)| {
            Err(Fail::Environmental("no runner".into()))
        },
        None,
    );
    assert!(matches!(r, Err(Fail::Environmental(_))));
}
