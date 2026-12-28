// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 2925: a node's share of a split check builds the workspace once. With room for one
//! job the whole share is one job (one build, each shard run in turn from it); with room for more,
//! one job builds into a directory of the node and the shards run from it. The build has its own
//! allowance: the tests' limit counts from when they start. The node is a fake: the closure that
//! stands for `execute_split` records the jobs it is given and answers as a node would. No clock
//! is read: `Budget` is driven through its `_at` seams.

use mason_daemon::node_split::{
    parts_of, plan, run_node_share, run_planned, split, Budget, Open, SplitRun,
};
use mason_daemon::remote::{spec_for, Fail, Finished, Outcome, RunSpec};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const SC: &str = "MASON_TEST_HELPERS_BUILT=1 python3 -I scripts/test-shard.py -- cargo test";

fn jobs(n: u32) -> Vec<RunSpec> {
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
    split(&rs, n, SC, vec![], false)
}

fn finished(code: i32, output: &str) -> Finished {
    Finished {
        code,
        signal: 0,
        output: output.to_string(),
        timed_out: false,
        stop: None,
        ran_ms: Some(1000),
        phase: None,
        run_s: None,
        timeout_min: None,
        platform: None,
        ran_on: "node n1".into(),
        parts: vec![],
        missing: vec![],
    }
}

/// What the share job prints when shard `red` fails and the others pass.
fn share_output(shards: &[u32], red: Option<u32>) -> String {
    let mut o = String::from("mason-share: tests start\n");
    for s in shards {
        let c = i32::from(red == Some(*s));
        o.push_str(&format!(
            "mason-share: shard {s} begin\nran shard {s}\nmason-share: shard {s} end {c}\n"
        ));
    }
    o
}

#[test]
fn a_split_with_node_width_one_runs_its_node_shards_in_one_job_with_one_build() {
    let all = jobs(4);
    let calls: Mutex<Vec<Vec<RunSpec>>> = Mutex::new(vec![]);
    let budget = Budget::new(Duration::from_secs(600));
    let r = run_node_share(&all, 1, 4, SC, &budget, &|js: &[RunSpec], w: usize| {
        calls.lock().unwrap().push(js.to_vec());
        assert_eq!(w, 1);
        Ok(SplitRun {
            outcome: Outcome::Done(finished(1, &share_output(&[1, 2, 3, 4], Some(3)))),
            unstarted: vec![],
        })
    })
    .unwrap();
    let calls = calls.into_inner().unwrap();
    assert_eq!(calls.len(), 1, "one call");
    assert_eq!(calls[0].len(), 1, "one job for the four shards");
    let job = &calls[0][0];
    let build = job.build.as_deref().expect("a build step");
    assert!(build.contains("MASON_EMIT_MANIFEST="), "{build}");
    assert!(job.command.contains("for k in 1 2 3 4"), "{}", job.command);
    assert!(job.command.contains("MASON_PREBUILT="), "{}", job.command);
    assert!(
        !job.command.contains("MASON_EMIT_MANIFEST"),
        "the shards do not build"
    );
    let Outcome::Done(f) = r.outcome else {
        panic!("a result")
    };
    let shards: Vec<u32> = f.parts.iter().map(|p| p.shard).collect();
    assert_eq!(shards, vec![1, 2, 3, 4], "reported per shard");
    assert_eq!(f.parts[2].code, 1);
    assert_eq!(f.parts[0].code, 0);
    assert!(f.parts[0].output.contains("ran shard 1"));
    assert!(!f.parts[0].output.contains("ran shard 2"));
    assert_ne!(f.code, 0);
}

#[test]
fn a_wider_node_split_builds_once_and_shares_the_executables() {
    let all = jobs(4);
    let calls: Mutex<Vec<(Vec<RunSpec>, usize)>> = Mutex::new(vec![]);
    let budget = Budget::with_build(Duration::from_secs(600), Duration::from_secs(300));
    let r = run_node_share(&all, 3, 4, SC, &budget, &|js: &[RunSpec], w: usize| {
        calls.lock().unwrap().push((js.to_vec(), w));
        Ok(SplitRun {
            outcome: Outcome::Done(finished(0, "ok\n")),
            unstarted: vec![],
        })
    })
    .unwrap();
    assert!(matches!(r.outcome, Outcome::Done(_)));
    let calls = calls.into_inner().unwrap();
    assert_eq!(calls.len(), 2, "a build, then the shards");
    let (build, w) = &calls[0];
    assert_eq!((build.len(), *w), (1, 1));
    assert!(build[0].command.contains("MASON_EMIT_MANIFEST="));
    let (shards, w) = &calls[1];
    assert_eq!((shards.len(), *w), (4, 3));
    let dir_of = |c: &str| {
        c.split("MASON_PREBUILT=\"")
            .nth(1)
            .map(|r| r.split('"').next().unwrap().to_string())
    };
    let emit_dir = build[0]
        .command
        .split("MASON_EMIT_MANIFEST=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_string();
    for j in shards {
        assert!(!j.command.contains("MASON_EMIT_MANIFEST"), "{}", j.command);
        assert_eq!(dir_of(&j.command).as_deref(), Some(emit_dir.as_str()));
    }
    // The tests' limit counts from here: the build's allowance is spent.
    assert!(budget.build_allowance().is_zero());
}

#[test]
fn a_failed_build_is_the_shares_result_and_no_shard_runs() {
    let all = jobs(4);
    let n = Mutex::new(0);
    let budget = Budget::new(Duration::from_secs(600));
    let r = run_node_share(&all, 2, 4, SC, &budget, &|_js: &[RunSpec], _w: usize| {
        *n.lock().unwrap() += 1;
        Ok(SplitRun {
            outcome: Outcome::Done(finished(101, "error[E0425]\n")),
            unstarted: vec![],
        })
    })
    .unwrap();
    assert_eq!(*n.lock().unwrap(), 1);
    let Outcome::Done(f) = r.outcome else {
        panic!("a result")
    };
    assert_ne!(f.code, 0);
    assert!(f.output.contains("E0425"));
}

#[test]
fn a_shard_limit_starts_when_its_tests_start() {
    let t0 = Instant::now();
    let limit = Duration::from_secs(100);
    let b = Budget::new_at(t0, limit, Duration::from_secs(300));
    let at = |s: u64| t0 + Duration::from_secs(s);
    // While it builds, the tests' limit is untouched.
    assert_eq!(b.remaining_at(at(250)), limit);
    assert_eq!(b.build_allowance(), Duration::from_secs(300));
    // Output that is not the marker changes nothing.
    b.note_output_at(at(10), b"Compiling x\n");
    assert!(b.build_elapsed().is_none());
    // The tests start at 250 s: the limit counts from there.
    b.note_output_at(at(250), b"mason-share: tests start\n");
    assert_eq!(b.build_elapsed(), Some(Duration::from_secs(250)));
    assert_eq!(b.remaining_at(at(250)), limit);
    assert_eq!(b.remaining_at(at(300)), Duration::from_secs(50));
    assert!(b.remaining_at(at(350)).is_zero());
    assert!(b.build_allowance().is_zero());
    // A second marker does not move the start.
    b.note_output_at(at(340), b"mason-share: tests start\n");
    assert_eq!(b.remaining_at(at(300)), Duration::from_secs(50));
    // Without an allowance the limit counts from the start, as it did.
    let c = Budget::new_at(t0, limit, Duration::ZERO);
    assert_eq!(c.remaining_at(at(30)), Duration::from_secs(70));
    // A build that overran its allowance spends the tests' limit.
    let d = Budget::new_at(t0, limit, Duration::from_secs(60));
    assert_eq!(d.remaining_at(at(100)), Duration::from_secs(60));
}

#[test]
fn shards_the_node_cannot_run_now_go_to_github_at_the_start() {
    // The node has room for one job; GitHub has three runners free.
    let p = plan(8, 1, Some(3));
    assert_eq!(p.node, vec![1, 2, 3, 4, 5]);
    assert_eq!(p.github, vec![6, 7, 8]);
    let all = jobs(8);
    let node_calls = Mutex::new(vec![]);
    let gh_calls = Mutex::new(vec![]);
    let r = run_planned(
        &p,
        "node n1",
        &|shards: &[u32]| {
            node_calls.lock().unwrap().push(shards.to_vec());
            let mine: Vec<RunSpec> = shards
                .iter()
                .map(|n| all[*n as usize - 1].clone())
                .collect();
            let budget = Budget::new(Duration::from_secs(600));
            let jobs_seen = Mutex::new(0);
            let out = run_node_share(&mine, 1, 8, SC, &budget, &|js: &[RunSpec], _w: usize| {
                *jobs_seen.lock().unwrap() += js.len();
                Ok(SplitRun {
                    outcome: Outcome::Done(finished(0, &share_output(shards, None))),
                    unstarted: vec![],
                })
            });
            // The node's five shards are one job: one build.
            assert_eq!(*jobs_seen.lock().unwrap(), 1);
            out
        },
        &|o: &Open, _stop: &(dyn Fn() -> bool + Sync)| {
            let s = o.claim();
            gh_calls.lock().unwrap().push(s.clone());
            let mut f = finished(0, "");
            f.parts = parts_of(&share_output(&s, None));
            Ok::<_, Fail>(Outcome::Done(f))
        },
        None,
    );
    let Ok(Outcome::Done(f)) = r else {
        panic!("the check should answer")
    };
    assert_eq!(node_calls.into_inner().unwrap(), vec![vec![1, 2, 3, 4, 5]]);
    assert_eq!(gh_calls.into_inner().unwrap(), vec![vec![6, 7, 8]]);
    let order: Vec<u32> = f.parts.iter().map(|p| p.shard).collect();
    assert_eq!(order, (1..=8).collect::<Vec<u32>>());
    assert_eq!(f.code, 0);
}

#[test]
fn the_node_pack_carries_the_helpers() {
    // The node's build job runs the same `test-shard.py --emit-manifest`, which packs the helper
    // binaries of scripts/lib/test-helpers.txt whatever the pick (#3327).
    let build = &jobs(4);
    assert!(build.iter().all(|j| j.command.contains("test-shard.py")));
    let emit = mason_daemon::node_split::builds_once(SC);
    assert!(emit);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let py = std::fs::read_to_string(root.join("scripts/test-shard.py")).unwrap();
    assert!(py.contains("pack_helpers(groups, items0, helpers)"));
    let list = std::fs::read_to_string(root.join("scripts/lib/test-helpers.txt")).unwrap();
    assert!(list.contains("fake-claude"));
}

/// A share job cut at its limit: shards `done` ended, `cut` began and did not.
fn cut_share(done: &[u32], cut: u32, red: Option<u32>) -> Finished {
    let mut o = share_output(done, red);
    o.push_str(&format!(
        "mason-share: shard {cut} begin\ntest in_cut ... ok\n"
    ));
    let mut f = finished(1, &o);
    f.timed_out = true;
    f
}

#[test]
fn shards_left_when_a_one_slot_share_is_cut_run_elsewhere() {
    for red in [None, Some(2)] {
        let p = plan(8, 1, Some(0));
        let all = jobs(8);
        let gh_calls = Mutex::new(vec![]);
        let r = run_planned(
            &p,
            "node n1",
            &|shards: &[u32]| {
                let mine: Vec<RunSpec> = shards
                    .iter()
                    .map(|n| all[*n as usize - 1].clone())
                    .collect();
                let budget = Budget::new(Duration::from_secs(600));
                run_node_share(&mine, 1, 8, SC, &budget, &|_js: &[RunSpec], _w: usize| {
                    Ok(SplitRun {
                        outcome: Outcome::Done(cut_share(&[1, 2, 3, 4, 5], 6, red)),
                        unstarted: vec![],
                    })
                })
            },
            &|o: &Open, _stop: &(dyn Fn() -> bool + Sync)| {
                let s = o.claim();
                gh_calls.lock().unwrap().push(s.clone());
                let mut f = finished(0, "");
                f.parts = parts_of(&share_output(&s, None));
                Ok::<_, Fail>(Outcome::Done(f))
            },
            None,
        );
        let Ok(Outcome::Done(f)) = r else {
            panic!("the check should answer")
        };
        assert_eq!(gh_calls.into_inner().unwrap(), vec![vec![6, 7, 8]]);
        let order: Vec<u32> = f.parts.iter().map(|p| p.shard).collect();
        assert_eq!(order, (1..=8).collect::<Vec<u32>>());
        assert!(!f.timed_out);
        assert!(f.missing.is_empty());
        assert!(!f.output.contains("not run"), "{}", f.output);
        assert!(!f.output.contains("in_cut"), "{}", f.output);
        assert_eq!(f.code != 0, red.is_some());
    }
}
