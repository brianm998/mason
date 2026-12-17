// SPDX-License-Identifier: GPL-3.0-or-later

//! #2596: a split check holds its node unit only while its node shards run, and GitHub shards no
//! runner has been granted come back to the node. The node and GitHub parts are fakes driven by
//! channels; no duration is asserted. A task's test step (`suites::run_on_node`) goes through the
//! same `execute_on_node` as a check, so it is the same `run_planned`; the daemon-level run of it
//! is the exit script's.

use mason_daemon::node_split::{nothing_ran, plan, run_planned, NodeSeat, Open, SplitRun};
use mason_daemon::remote::{Finished, Outcome, Part};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

const LONG: Duration = Duration::from_secs(60);

fn finished(shards: &[u32]) -> Finished {
    Finished {
        code: 0,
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
                code: 0,
                signal: 0,
                output: format!("shard {n}\n"),
                run_s: 1,
                build_s: 0,
            })
            .collect(),
        missing: vec![],
    }
}

fn ran(shards: &[u32]) -> Result<SplitRun, mason_daemon::remote::Fail> {
    Ok(SplitRun {
        outcome: Outcome::Done(finished(shards)),
        unstarted: vec![],
    })
}

#[test]
fn the_node_unit_is_back_before_the_github_part_returns() {
    let held = AtomicBool::new(true);
    let (tx, rx) = mpsc::channel::<()>();
    let (tx, rx) = (Mutex::new(tx), Mutex::new(rx));
    let p = plan(4, 2, Some(100));
    let release = || {
        held.store(false, Ordering::SeqCst);
        let _ = tx.lock().unwrap().send(());
    };
    let regain = |_: &dyn Fn() -> bool| {
        held.store(true, Ordering::SeqCst);
        true
    };
    let room = || 0usize;
    let say = |_: &str| {};
    let seat = NodeSeat {
        release: &release,
        regain: &regain,
        room: &room,
        width: 2,
        pause: Duration::from_millis(1),
        say: &say,
    };
    let r = run_planned(
        &p,
        "node n1",
        &|s: &[u32]| ran(s),
        &|open: &Open, _| {
            // GitHub has no runner until the node's unit has gone back.
            rx.lock()
                .unwrap()
                .recv_timeout(LONG)
                .expect("the node unit was not released");
            assert!(!held.load(Ordering::SeqCst));
            let s = open.claim();
            Ok(Outcome::Done(finished(&s)))
        },
        Some(&seat),
    );
    let Ok(Outcome::Done(f)) = r else {
        panic!("answer")
    };
    assert_eq!(f.parts.len(), 4);
    assert!(f.ran_on.contains("shard 3 on GitHub"), "{}", f.ran_on);
}

#[test]
fn shards_no_runner_was_granted_for_run_on_the_node_once_each() {
    let held = AtomicBool::new(true);
    let calls = Mutex::new(vec![]);
    let said = Mutex::new(String::new());
    let p = plan(4, 2, Some(100));
    let release = || held.store(false, Ordering::SeqCst);
    let regain = |_: &dyn Fn() -> bool| {
        held.store(true, Ordering::SeqCst);
        true
    };
    let room = || 2usize;
    let say = |t: &str| said.lock().unwrap().push_str(t);
    let seat = NodeSeat {
        release: &release,
        regain: &regain,
        room: &room,
        width: 2,
        pause: Duration::from_millis(1),
        say: &say,
    };
    let withdrawn = AtomicBool::new(false);
    let r = run_planned(
        &p,
        "node n1",
        &|s: &[u32]| {
            assert!(held.load(Ordering::SeqCst), "a node job without its unit");
            calls.lock().unwrap().push(s.to_vec());
            ran(s)
        },
        &|open: &Open, _| {
            // No runner ever comes: the request is withdrawn when the node has taken them all.
            while !open.is_empty() {
                std::thread::sleep(Duration::from_millis(1));
            }
            withdrawn.store(true, Ordering::SeqCst);
            Ok(Outcome::Done(nothing_ran()))
        },
        Some(&seat),
    );
    let Ok(Outcome::Done(f)) = r else {
        panic!("answer")
    };
    assert!(withdrawn.load(Ordering::SeqCst));
    assert_eq!(*calls.lock().unwrap(), vec![vec![1, 2], vec![3, 4]]);
    assert_eq!(f.parts.len(), 4);
    for n in 1..=4 {
        assert_eq!(
            f.parts.iter().filter(|p| p.shard == n).count(),
            1,
            "shard {n} ran once"
        );
    }
    assert!(
        f.ran_on.contains("shard 3 on node n1 (moved"),
        "{}",
        f.ran_on
    );
    assert!(f.ran_on.contains("shard 1 on node n1,"), "{}", f.ran_on);
    assert!(said
        .lock()
        .unwrap()
        .contains("moved from the GitHub line to node n1"));
    assert!(
        !held.load(Ordering::SeqCst),
        "the unit goes back at the end"
    );
}

#[test]
fn a_shard_github_has_a_runner_for_stays_there() {
    let (tx, rx) = mpsc::channel::<()>();
    let (tx, rx) = (Mutex::new(tx), Mutex::new(rx));
    let calls = Mutex::new(vec![]);
    let p = plan(4, 2, Some(100));
    let release = || {};
    let regain = |_: &dyn Fn() -> bool| true;
    let room = || 2usize;
    let say = |_: &str| {};
    let seat = NodeSeat {
        release: &release,
        regain: &regain,
        room: &room,
        width: 2,
        pause: Duration::from_millis(1),
        say: &say,
    };
    let r = run_planned(
        &p,
        "node n1",
        &|s: &[u32]| {
            // The node's own shards end only after GitHub has been granted its runner.
            rx.lock()
                .unwrap()
                .recv_timeout(LONG)
                .expect("GitHub never claimed");
            calls.lock().unwrap().push(s.to_vec());
            ran(s)
        },
        &|open: &Open, _| {
            let s = open.claim();
            let _ = tx.lock().unwrap().send(());
            Ok(Outcome::Done(finished(&s)))
        },
        Some(&seat),
    );
    let Ok(Outcome::Done(f)) = r else {
        panic!("answer")
    };
    assert_eq!(*calls.lock().unwrap(), vec![vec![1, 2]]);
    assert!(f.ran_on.contains("shard 3 on GitHub"), "{}", f.ran_on);
    assert!(f.ran_on.contains("shard 4 on GitHub"), "{}", f.ran_on);
}

#[test]
fn a_full_github_pool_plans_every_shard_for_the_node() {
    let p = plan(4, 2, Some(0));
    assert_eq!(p.node, vec![1, 2, 3, 4]);
    assert!(p.github.is_empty());
    // With room for the rest, as before.
    let p = plan(4, 2, Some(2));
    assert_eq!((p.node, p.github), (vec![1, 2], vec![3, 4]));
}
