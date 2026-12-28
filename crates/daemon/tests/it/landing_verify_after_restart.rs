// SPDX-License-Identifier: GPL-3.0-or-later

//! #3012: `verify = "after"` across a restart. The hold a red post-land run put on admissions and
//! the landings still owed a post-land run are kept in the store; a new daemon puts the hold back
//! and runs the owed run again; and the red is in the known-red record for later batches.
//!
//! Real git, real suites, the real coordinator, as in `landing_verify_after.rs`; no timing is
//! asserted (every wait is for a state, not for a time).

use crate::support;
use mason_core::*;
use std::path::Path;
use support::lw::*;
use support::*;

fn toml() -> String {
    "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 4\nverify = \"after\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
        .to_string()
}

fn pid(d: &mason_daemon::Daemon) -> ProjectId {
    d.project_id_by_name("scratch").unwrap()
}

/// Land a task that is red on `integration` once it is on the base, and wait until its post-land
/// run is over (the hold is set and the landing is no longer owed a run).
fn land_a_red(w: &W) -> TaskId {
    let bad = w.task("breaks integration", &[("stale.a", "1"), ("stale.b", "1")]);
    wait_for("it to land", 300, || w.landed(bad));
    wait_for("the hold", 300, || {
        w.d.landing().post_land_hold(pid(&w.d)).is_some()
    });
    wait_for("the run to be over", 60, || {
        w.d.store.postland_pending().unwrap().is_empty()
    });
    bad
}

#[test]
fn a_post_land_hold_survives_a_restart() {
    let w = world_built(&toml(), &[]);
    land_a_red(&w);
    let before = w.d.landing().post_land_hold(pid(&w.d)).unwrap();
    assert_eq!(w.d.store.postland_holds().unwrap().len(), 1);

    w.d.shut_down();
    let d2 = w.s.start();
    let after = d2
        .landing()
        .post_land_hold(pid(&d2))
        .expect("the hold is back after the restart");
    assert_eq!(after.reason, before.reason);
    assert_eq!(after.fix, before.fix);
}

#[test]
fn a_post_land_run_cut_by_a_restart_runs_again_at_startup() {
    let w = world_built(&toml(), &[]);
    let bad = land_a_red(&w);
    let row =
        w.d.store
            .batches(Some("scratch"), 50)
            .unwrap()
            .into_iter()
            .find(|b| b.tasks.split(',').any(|t| t.trim() == bad.0.to_string()))
            .expect("the batch of the landed task");
    assert!(!row.head.is_empty());
    // As if the daemon had gone down inside the post-land run: the landing is still owed one and
    // the hold is not there to say what the run found.
    w.d.store.clear_postland_hold("scratch").unwrap();
    w.d.store
        .add_postland_pending("scratch", row.id, &row.head)
        .unwrap();
    assert!(w.d.store.postland_holds().unwrap().is_empty());

    w.d.shut_down();
    let d2 = w.s.start();
    wait_for("the run to be done again", 300, || {
        d2.store.postland_pending().unwrap().is_empty()
    });
    // It found the red again. The first run recorded it and filed its fix, so it is a known red
    // and sets no new hold (#4343); the note is written only by a run that saw it.
    let note = d2.store.batch(row.id).unwrap().unwrap().note;
    assert!(note.contains("integration"), "{note}");
    assert!(note.contains("(known)"), "{note}");
}

#[test]
fn a_post_land_red_is_recorded_as_red_on_develop_for_later_batches() {
    let w = world_built(&toml(), &[]);
    land_a_red(&w);
    let reds = w.d.store.ledger_base_reds("integration", 0).unwrap();
    assert!(
        !reds.is_empty(),
        "the post-land red is in the known-red record of the base"
    );
}

#[test]
fn mason_landing_toml_lands_a_tested_task_alone() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let text = std::fs::read_to_string(root.join(".mason/landing.toml")).unwrap();
    let cfg = mason_landing::config::parse(&text).expect("the repository's landing.toml parses");
    assert_eq!(cfg.verify, mason_landing::config::Verify::After);
    assert_eq!(cfg.mode, mason_landing::config::Mode::Direct);
    // Tasks that do not qualify go through the batch path, capped.
    assert_eq!(cfg.max_size, 4);
}
