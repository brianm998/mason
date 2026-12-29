// SPDX-License-Identifier: GPL-3.0-or-later

//! #4462: a complete post-land run is the verdict of the landings it ran for, so they no longer
//! count towards `max_unproven`. No timing is asserted; every wait is for a state.

use crate::support;
use mason_core::ProjectId;
use mason_daemon::landing::{load_config, unproven_landings, unproven_note};
use mason_store::PostlandRun;
use support::lw::*;
use support::*;

const AFTER: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"after\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";

/// Land one task with `checks` as the suites' script, and wait for its post-land run.
fn land(checks: &str, files: &[(&str, &str)]) -> (W, ProjectId, PostlandRun) {
    let w = world_built(AFTER, &[("checks.sh", checks)]);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let t = w.task("one", files);
    wait_for("it to land", 300, || w.landed(t));
    wait_for("the post-land run to be over", 300, || {
        w.d.store.postland_pending().unwrap().is_empty()
    });
    let mut runs =
        w.d.store
            .postland_runs(Some("scratch"), 0, u64::MAX)
            .unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    (w, pid, runs.remove(0))
}

fn note(w: &W, pid: ProjectId) -> String {
    let cfg = load_config(&w.d, pid).unwrap();
    unproven_note(&w.d, pid, &cfg).expect("a limit applies")
}

#[test]
fn a_green_post_land_run_of_the_whole_pick_settles_its_landings() {
    let (w, pid, run) = land(CHECKS, &[("x/one.txt", "1")]);
    assert_eq!((run.outcome.as_str(), run.complete), ("green", true));
    assert_eq!(unproven_landings(&w.d, pid), 0);
    assert_eq!(note(&w, pid), "0 of 2 landings unproven");
}

#[test]
fn an_unfinished_post_land_run_leaves_the_landing_unproven() {
    // In the post-land checkout the suite only reports that it ran out of time.
    let cut = CHECKS.replacen(
        "echo \"1..1\"\n",
        "echo \"1..1\"\ncase \"$PWD\" in *-postland*) \
         echo \"not ok 1 - s1 (not run: out of time)\"; exit 1;; esac\n",
        1,
    );
    let (w, pid, run) = land(&cut, &[("x/one.txt", "1")]);
    assert_eq!((run.outcome.as_str(), run.complete), ("unfinished", false));
    assert_eq!(unproven_landings(&w.d, pid), 1);
    assert_eq!(
        note(&w, pid),
        format!(
            "1 of 2 landings unproven (oldest: batch #{}, waiting for a base verdict \
             (its post-land run ended unfinished))",
            run.batches
        )
    );
}

#[test]
fn a_red_post_land_run_settles_the_landing_and_holds_admissions() {
    let (w, pid, run) = land(CHECKS, &[("stale.a", "1"), ("stale.b", "1")]);
    assert_eq!((run.outcome.as_str(), run.complete), ("red", true));
    assert_eq!(unproven_landings(&w.d, pid), 0);
    assert!(w.d.landing().post_land_hold(pid).is_some());
}
