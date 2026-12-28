// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Run time against load (#3144): the load a run started under is stored with its sample, and
//! the fit gives a busier host a longer estimate. Data only; no clocks are asserted.

use crate::support::*;
use mason_daemon::placetimes as pt;

const MIN: u64 = 60_000;

#[test]
fn a_placement_sample_records_the_load_at_start() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let load = pt::Load { gha: 7, jobs: 3 };
    pt::record_loaded(&d, "scratch", "k", "n1", "marmot", 5 * MIN, 0, false, load);
    let got = pt::loaded_samples(&d, "scratch", "k", "n1");
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].ms, got[0].load), (5 * MIN, load));
    // The plain samples are unchanged by the new columns.
    assert_eq!(pt::samples(&d, "scratch", "k", "n1").len(), 1);
}

#[test]
fn a_busier_node_gets_a_longer_estimate() {
    let run = |jobs: u64, ms: u64| pt::LoadedSample {
        ms,
        hit: false,
        picked: 0,
        load: pt::Load { gha: 0, jobs },
    };
    // 10 min alone, 20 min with four jobs, 30 min with eight.
    let runs = vec![run(0, 10 * MIN), run(4, 20 * MIN), run(8, 30 * MIN)];
    let idle = pt::fit_ms("n1", &runs, pt::Band::Whole, 0).expect("fit");
    let busy = pt::fit_ms("n1", &runs, pt::Band::Whole, 8).expect("fit");
    assert_eq!((idle, busy), (10 * MIN, 30 * MIN));
    // Too few runs: no fit. No spread in load: the median.
    assert_eq!(pt::fit_ms("n1", &runs[..2], pt::Band::Whole, 8), None);
    let flat = vec![run(2, 10 * MIN), run(2, 12 * MIN), run(2, 14 * MIN)];
    assert_eq!(pt::fit_ms("n1", &flat, pt::Band::Whole, 9), Some(12 * MIN));
    // Placement sees it: the samples are moved to the load now.
    let plain = vec![
        pt::Sample {
            ms: 20 * MIN,
            wait_ms: 0,
            hit: false,
            at_ms: 0,
            picked: 0
        };
        3
    ];
    let at = |jobs| pt::at_load("n1", &runs, plain.clone(), pt::Load { gha: 0, jobs });
    assert!(at(8)[0].ms > at(0)[0].ms);
    // GitHub's load is its units, not jobs.
    let gh = vec![
        pt::LoadedSample {
            load: pt::Load { gha: 0, jobs: 0 },
            ..run(0, 4 * MIN)
        },
        pt::LoadedSample {
            load: pt::Load { gha: 10, jobs: 0 },
            ..run(0, 8 * MIN)
        },
        pt::LoadedSample {
            load: pt::Load { gha: 20, jobs: 0 },
            ..run(0, 12 * MIN)
        },
    ];
    assert_eq!(
        pt::fit_ms(pt::GITHUB, &gh, pt::Band::Whole, 20),
        Some(12 * MIN)
    );
}
