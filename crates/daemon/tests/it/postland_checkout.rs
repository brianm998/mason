// SPDX-License-Identifier: GPL-3.0-or-later

//! Two post-land runs of a project that overlap each have a checkout of their own, and a run
//! whose checkout vanished is no result rather than a red. Real git, real suites, the real
//! coordinator; no timing is asserted, every wait is for a state.

use crate::support;
use mason_core::*;
use mason_daemon::landing::run_outside_post_land;
use support::lw::*;
use support::*;

const TOML: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"before\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";

fn tweak(d: String) -> String {
    d.replacen(
        "\"a/**\" = [\"alpha\"]",
        "\"a/**\" = [\"alpha\", \"integration\"]",
        1,
    )
    .replacen(
        "command = \"sh checks.sh integration\"",
        "command = \"sh own.sh\"",
        1,
    )
}

fn world(script: &str) -> W {
    world_built_tweaked(TOML, "", &[("own.sh", script)], false, &tweak)
}

/// Push a change to the base and give the range a post-land run of it takes.
fn pushed_range(w: &W, body: &str) -> (ProjectId, Vec<(u64, String)>) {
    w.s.push_files(&[("a/x.txt", body)], "hand merge");
    sh(&w.s.repo, &["fetch", "-q", "--prune", "origin"]);
    let tip = sh(&w.s.repo, &["rev-parse", "origin/main"])
        .trim()
        .to_string();
    let pid = w.d.project_id_by_name("scratch").unwrap();
    (pid, vec![(0, tip.clone()), (0, tip)])
}

#[test]
fn an_overlapping_run_does_not_remove_a_checkout_in_use() {
    let gate = std::env::temp_dir().join(format!("mason-postland-gate-{}", std::process::id()));
    std::fs::create_dir_all(&gate).unwrap();
    // The first run of the suite waits to be let go and then reads its own checkout; any later
    // one passes at once. The wait is bounded only so a failed test leaves no script behind.
    let script = format!(
        r#"#!/bin/sh
echo "1..1"
if mkdir '{gate}/first' 2>/dev/null; then
  : > '{gate}/started'
  i=0
  while [ ! -f '{gate}/go' ] && [ $i -lt 6000 ]; do sleep 0.05; i=$((i+1)); done
  if [ ! -f own.sh ]; then : > '{gate}/lost'; echo "not ok 1 - t::checkout"; exit 1; fi
fi
echo "ok 1 - t::checkout"
"#,
        gate = gate.display()
    );
    let w = world(&script);
    let (pid, range) = pushed_range(&w, "1\n");
    let first = {
        let (d, range) = (w.d.clone(), range.clone());
        std::thread::spawn(move || run_outside_post_land(&d, pid, &range))
    };
    wait_for("the first run to be in its suite", 300, || {
        gate.join("started").exists()
    });
    // A whole second run, from its checkout to its removal, while the first is still going. It
    // is of a newer tip, as two runs never share a step host id.
    let (_, newer) = pushed_range(&w, "2\n");
    let second = run_outside_post_land(&w.d, pid, &newer);
    std::fs::write(gate.join("go"), "").unwrap();
    let first = first.join().unwrap().unwrap();
    let second = second.unwrap();
    // Said apart from the verdict: the rerun of a red is in a checkout of its own and is green.
    assert!(
        !gate.join("lost").exists(),
        "the first run lost its checkout"
    );
    assert!(second.green, "{second:?}");
    assert!(first.green, "{first:?}");
    assert!(first.fixes.is_empty(), "{first:?}");
    let _ = std::fs::remove_dir_all(&gate);
}

#[test]
fn a_run_whose_checkout_vanished_is_no_result_not_a_red() {
    // The suite takes the checkout's link to its repository away, then reports a failure.
    let w = world(
        "#!/bin/sh\necho \"1..1\"\nmv .git gone.git\necho \"not ok 1 - t::checkout\"\nexit 1\n",
    );
    let (pid, range) = pushed_range(&w, "1\n");
    let why = run_outside_post_land(&w.d, pid, &range).unwrap_err();
    assert!(why.contains("vanished"), "{why}");
    let runs =
        w.d.store
            .postland_runs(Some("scratch"), 0, u64::MAX)
            .unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].outcome, "no_result", "{runs:?}");
    assert!(w.d.store.ledger().unwrap().is_empty());
}
