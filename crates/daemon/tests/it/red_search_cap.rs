// SPDX-License-Identifier: GPL-3.0-or-later

//! The search of a red landing batch is bounded (L9): a base the ledger knows red is not
//! probed, members of up to eight are probed side by side, and after six runs the search
//! hands over to the blame. The engine is a model; nothing here waits on a clock.

use mason_landing::plan::*;
use std::cell::RefCell;

/// Run the bounded search over `ids` where `bad` tasks make a set red; returns the result,
/// whether it handed over, and the probes asked (one entry per call, with its sets).
fn search(ids: &[u64], bad: &[u64], known: BaseKnown) -> (SubFound, bool, Vec<usize>) {
    let calls: RefCell<Vec<usize>> = Default::default();
    let mut probe = |sets: &[Vec<u64>]| -> Vec<bool> {
        calls.borrow_mut().push(sets.len());
        sets.iter()
            .map(|s| s.iter().any(|t| bad.contains(t)))
            .collect()
    };
    let mut finish = |_: &[u64]| Finished::Left;
    let halt = || false;
    let mut ops = SubOps {
        probe: &mut probe,
        finish: &mut finish,
        halt: &halt,
    };
    let (f, h) = pin_sub_batches_bounded(ids, None, true, known, SEARCH_RUN_CAP, &mut ops);
    (f, h, calls.into_inner())
}

#[test]
fn a_known_red_tip_skips_the_base_probe() {
    let (f, h, calls) = search(&[1, 2, 3], &[1], BaseKnown::Red);
    assert_eq!(f.pin, Pin::Base);
    assert!(!h);
    assert!(calls.is_empty(), "no run was asked: {calls:?}");
}

#[test]
fn members_of_a_batch_of_eight_are_probed_side_by_side() {
    assert_eq!(MEMBER_PROBE_MAX, 8);
    let ids: Vec<u64> = (1..=8).collect();
    // The old path probes each member but the last in one call.
    let mut seen = vec![];
    let mut red_probe = |sets: &[Vec<u64>]| -> Vec<bool> {
        seen.push(sets.len());
        sets.iter().map(|s| s == &vec![3]).collect()
    };
    let mut red = |s: &[u64]| s.contains(&3);
    let mut pair = |_: &[u64], _: &[u64]| (false, false);
    let mut passed = |_: &[u64]| {};
    let mut shares = |_: &[u64], _: &mut dyn FnMut(&[u64]) -> bool| false;
    let found = pin_early_probed(
        &ids,
        None,
        &mut red,
        Some(&mut red_probe),
        Some(&mut pair),
        &mut passed,
        false,
        &mut shares,
    );
    assert_eq!(found, Pin::Groups(vec![vec![3]]));
    assert!(seen.first().is_some_and(|n| *n >= 7), "{seen:?}");
}

#[test]
fn the_search_hands_over_to_blame_after_six_runs() {
    let ids: Vec<u64> = (1..=16).collect();
    // Every task is bad: the search would go on for dozens of runs.
    let bad = ids.clone();
    let (_, handed, calls) = search(&ids, &bad, BaseKnown::Unknown);
    assert!(handed);
    let runs: usize = calls.iter().sum();
    assert!(runs <= SEARCH_RUN_CAP + 3, "runs {runs}");

    // The run that crosses the cap is still read: of 1 and 2, alone, 2 is green and lands and
    // 1 is blamed. The other half would need a new run, so it is handed over.
    let mut probe = |sets: &[Vec<u64>]| -> Vec<bool> {
        sets.iter()
            .map(|s| s.contains(&1) || s.contains(&3))
            .collect()
    };
    let mut finish = |_: &[u64]| Finished::Landed;
    let halt = || false;
    let mut ops = SubOps {
        probe: &mut probe,
        finish: &mut finish,
        halt: &halt,
    };
    let ids: Vec<u64> = (1..=8).collect();
    let (f, handed) = pin_sub_batches_bounded(
        &ids,
        None,
        true,
        BaseKnown::Unknown,
        SEARCH_RUN_CAP,
        &mut ops,
    );
    assert!(handed);
    assert_eq!(f.pin, Pin::Groups(vec![vec![1]]));
    assert_eq!(f.landed, vec![vec![5, 6, 7, 8], vec![2]]);
}
