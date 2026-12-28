// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: the bundle script is a shell script run under a step host.

//! #3266: a develop check's quick suites that go to GitHub are sent as one run. The dispatch is
//! the same code whether the run's host is GitHub or this machine's step host: these tests run
//! the bundle where `hosted_check` runs a check, and look at what the run was and what each
//! member got back. What is not run here: a real GitHub runner (the bundle is one command in the
//! existing run, so the workflow does not change).

use crate::support;
use mason_daemon::checkbundle::{plan, run_hosted, script, Bundle, QuickCheck};
use mason_daemon::hostedcheck::{run, CheckSpec};
use std::path::Path;
use std::time::Duration;
use support::*;

fn grant() -> mason_daemon::remote::Grant {
    mason_daemon::remote::Grant::attached()
}

fn base(dir: &Path, tree: &str, reuse: bool) -> CheckSpec {
    CheckSpec {
        id_prefix: "t7r1-check-bundle".into(),
        log_dir: dir.join("logs"),
        cmd: String::new(),
        build: None,
        cwd: dir.to_path_buf(),
        env: vec![],
        limit: Duration::from_secs(60),
        tree: tree.into(),
        stop: None,
        holds: Default::default(),
        label: "#7 check".into(),
        place: None,
        global: false,
        reuse_delivered: reuse,
    }
}

fn qc(dir: &Path, suite: &str, body: &str, secs: u64) -> QuickCheck {
    QuickCheck {
        task: 7,
        suite: suite.into(),
        cmd: format!("echo x >> {}/ran-{suite}; {body}", dir.display()),
        est_secs: secs,
    }
}

fn lines(p: &Path) -> usize {
    std::fs::read_to_string(p).map_or(0, |t| t.lines().count())
}

fn the_bundle(checks: &[QuickCheck]) -> Bundle {
    let (mut bundles, _) = plan(checks);
    assert_eq!(bundles.len(), 1);
    bundles.remove(0)
}

#[test]
fn a_develop_check_on_github_sends_its_quick_suites_as_one_run() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    let b = the_bundle(&[
        qc(w, "fmt", "echo fmt-out", 5),
        qc(w, "guards", "echo guards-out", 5),
        qc(w, "exit-census", "echo census-out", 5),
    ]);
    // One runner unit for three suites, and the label names them.
    assert_eq!(b.units().get("gha"), Some(&1));
    let spec = mason_daemon::checkbundle::spec_of(base(w, "tree-a", false), &b);
    assert_eq!(spec.label, "#7 check fmt+guards+exit-census");
    assert_eq!(spec.holds.get("gha"), Some(&1));
    let out = run_hosted(&d, base(w, "tree-a", false), &b, None, &grant());
    assert_eq!(out.len(), 3);
    // One host run: every member's id is that run's id and its suite.
    let ids: std::collections::BTreeSet<String> = out
        .iter()
        .map(|(n, r)| {
            let id = r.as_ref().unwrap().id.clone();
            id.strip_suffix(&format!("-{n}")).unwrap().to_string()
        })
        .collect();
    assert_eq!(ids.len(), 1);
    for n in ["fmt", "guards", "exit-census"] {
        assert_eq!(lines(&w.join(format!("ran-{n}"))), 1);
    }
}

#[test]
fn each_bundle_member_gets_its_own_result_and_evidence() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    let b = the_bundle(&[
        qc(w, "fmt", "echo fmt-out", 5),
        qc(
            w,
            "guards",
            "echo guards-out; echo no-newline-at-end | tr -d '\\n'",
            5,
        ),
    ]);
    let out = run_hosted(&d, base(w, "tree-b", false), &b, None, &grant());
    for (n, r) in &out {
        let o = r.as_ref().unwrap();
        assert!(o.passed, "{n}");
        // The member's log, by its id, holds its own output and not the neighbour's.
        let log = std::fs::read_to_string(w.join("logs").join(format!("{}.log", o.id))).unwrap();
        assert!(
            log.contains(&format!("{n}-out")) || n == "guards",
            "{n}: {log}"
        );
        let other = if n == "fmt" { "guards-out" } else { "fmt-out" };
        assert!(!log.contains(other), "{n}: {log}");
        assert_eq!(o.full, log);
        assert!(!o.output.contains("MASON_BUNDLE_EXIT"));
    }
    let guards = out[1].1.as_ref().unwrap();
    assert!(guards.output.contains("guards-out"));
    assert!(guards.output.contains("no-newline-at-end"));
}

#[test]
fn a_red_bundle_member_does_not_fail_the_other_members() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    let b = the_bundle(&[
        qc(w, "fmt", "echo fmt-out", 5),
        qc(w, "guards", "echo guards-boom; exit 3", 5),
        qc(w, "exit-guards", "echo eg-out", 5),
    ]);
    let out = run_hosted(&d, base(w, "tree-c", false), &b, None, &grant());
    let passed: Vec<(&str, bool)> = out
        .iter()
        .map(|(n, r)| (n.as_str(), r.as_ref().unwrap().passed))
        .collect();
    assert_eq!(
        passed,
        [("fmt", true), ("guards", false), ("exit-guards", true)]
    );
    // The member after the red one still ran.
    assert_eq!(lines(&w.join("ran-exit-guards")), 1);
    assert!(out[1].1.as_ref().unwrap().output.contains("guards-boom"));
}

#[test]
fn a_slow_suite_keeps_its_own_run_beside_the_bundle() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    let checks = [
        qc(w, "fmt", "echo fmt-out", 5),
        qc(w, "guards", "echo guards-out", 5),
        qc(w, "clippy-all", "echo slow-out", 1800),
    ];
    let (bundles, alone) = plan(&checks);
    assert_eq!(bundles.len(), 1);
    let members: Vec<&str> = bundles[0].checks.iter().map(|c| c.suite.as_str()).collect();
    assert_eq!(members, ["fmt", "guards"]);
    assert_eq!(alone.len(), 1);
    assert_eq!(alone[0].suite, "clippy-all");
    assert!(!script(&bundles[0]).contains("ran-clippy-all"));
    // The slow suite goes out as a run of its own, under its own command.
    let mut own = base(w, "tree-d", false);
    own.id_prefix = "t7r1-check-clippy-all".into();
    own.cmd = alone[0].cmd.clone();
    let o = run(&d, &own, &grant()).unwrap();
    assert!(o.passed && o.output.contains("slow-out"));
    let out = run_hosted(&d, base(w, "tree-d", false), &bundles[0], None, &grant());
    assert_eq!(out.len(), 2);
    assert_eq!(lines(&w.join("ran-clippy-all")), 1);
    assert!(!out.iter().any(|(_, r)| r.as_ref().unwrap().id == o.id));
}

#[test]
fn a_takeover_reattaches_to_a_bundled_check() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    let b = the_bundle(&[
        qc(w, "fmt", "echo fmt-out", 5),
        qc(w, "guards", "echo guards-out", 5),
    ]);
    let first = run_hosted(&d, base(w, "tree-e", true), &b, None, &grant());
    assert!(first.iter().all(|(_, r)| r.as_ref().unwrap().passed));
    // The same tree and the same members give the same command: a second call (a daemon that
    // came back asking again) is answered from the first run, and nothing runs twice.
    let second = run_hosted(&d, base(w, "tree-e", true), &b, None, &grant());
    for (n, r) in &second {
        let o = r.as_ref().unwrap();
        assert!(o.passed, "{n}");
        assert!(o.reused.is_some(), "{n} was run again");
    }
    assert_eq!(lines(&w.join("ran-fmt")), 1);
    assert_eq!(lines(&w.join("ran-guards")), 1);
    // Another tree runs afresh.
    let third = run_hosted(&d, base(w, "tree-f", true), &b, None, &grant());
    assert!(third
        .iter()
        .all(|(_, r)| r.as_ref().unwrap().reused.is_none()));
    assert_eq!(lines(&w.join("ran-fmt")), 2);
}
