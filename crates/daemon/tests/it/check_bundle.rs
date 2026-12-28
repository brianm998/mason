// SPDX-License-Identifier: GPL-3.0-or-later

//! A task's quick checks share one runner (#3145).

use mason_daemon::checkbundle::*;

fn qc(task: u64, suite: &str, secs: u64) -> QuickCheck {
    QuickCheck {
        task,
        suite: suite.into(),
        cmd: format!("run-{suite}"),
        est_secs: secs,
    }
}

#[test]
fn quick_checks_of_one_task_share_one_runner() {
    let checks = vec![
        qc(1, "fmt", 60),
        qc(1, "guards", 90),
        qc(1, "clippy", 200),
        qc(1, "cargo", 3000),
        qc(2, "fmt", 60),
    ];
    let (bundles, alone) = plan(&checks);
    assert_eq!(bundles.len(), 1);
    assert_eq!(bundles[0].task, 1);
    let names: Vec<_> = bundles[0].checks.iter().map(|c| c.suite.as_str()).collect();
    assert_eq!(names, ["fmt", "guards", "clippy"]);
    // One runner unit for three checks.
    assert_eq!(bundles[0].units().get("gha"), Some(&1));
    // The slow check and the other task's lone check keep their own runs.
    let left: Vec<_> = alone.iter().map(|c| (c.task, c.suite.as_str())).collect();
    assert_eq!(left, [(1, "cargo"), (2, "fmt")]);
}

#[test]
fn each_bundled_check_keeps_its_own_result() {
    let b = Bundle {
        task: 1,
        checks: vec![qc(1, "fmt", 1), qc(1, "guards", 1), qc(1, "clippy", 1)],
    };
    let r = run_bundle(&b, |cmd| if cmd == "run-guards" { 3 } else { 0 });
    assert_eq!(r.len(), 3);
    assert!(r[0].passed && !r[1].passed && r[2].passed);
    assert_eq!(r[1].exit, 3);
    // The same through the script's output.
    let out =
        "noise\nMASON_BUNDLE_EXIT fmt 0\nMASON_BUNDLE_EXIT guards 3\nMASON_BUNDLE_EXIT clippy 0\n";
    assert_eq!(parse_results(out), r);
    assert!(script(&b).contains("MASON_BUNDLE_EXIT guards"));
}
