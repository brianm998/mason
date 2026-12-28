// SPDX-License-Identifier: GPL-3.0-or-later

//! A panic in a guarded body leaves nothing set (#2926): the update phase is failed and the
//! planner and the landing drain are cleared, the forced-whole claim is released and its
//! `full_tests` row is finished as cut off.

use crate::support::*;
use mason_core::full_test as full;
use std::panic::{catch_unwind, AssertUnwindSafe};

#[test]
fn a_panic_in_an_update_thread_fails_the_phase_and_clears_the_plan_and_the_drain() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    d.update_plan.lock().unwrap().running = Some("abc".into());
    d.landing.set_draining(true);
    assert!(d.landing.draining());
    mason_daemon::update_plan::guard_update(&d, "update-auto", || {
        panic!("injected update panic");
    });
    assert_eq!(d.update_status.lock().unwrap().phase, "failed");
    assert!(d.update_plan.lock().unwrap().running.is_none());
    assert!(!d.landing.draining());
}

#[test]
fn a_panic_in_a_forced_whole_run_releases_its_claim() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let key = "scratch:forced-whole".to_string();
    assert!(mason_daemon::introspect::claim(&d, &key));
    assert!(!mason_daemon::introspect::claim(&d, &key));
    let r = catch_unwind(AssertUnwindSafe(|| {
        let _g = mason_daemon::whole_every::ClaimGuard {
            d: d.clone(),
            key: key.clone(),
        };
        panic!("injected whole-run panic");
    }));
    assert!(r.is_err());
    assert!(mason_daemon::introspect::claim(&d, &key), "claim is free");
}

#[test]
fn a_panic_in_a_forced_whole_run_finishes_its_row_as_cut_off() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let id = d
        .store
        .add_full_test(&mason_store::FullTestRow {
            project: "scratch".into(),
            schedule: "nightly".into(),
            commit: "abc".into(),
            trigger: full::BATCH.into(),
            started_ms: 1,
            ..Default::default()
        })
        .unwrap();
    let r = catch_unwind(AssertUnwindSafe(|| {
        let _g = mason_daemon::whole_every::RowGuard {
            d: &d,
            id,
            armed: true,
        };
        panic!("injected whole-run panic");
    }));
    assert!(r.is_err());
    let rows = d.store.full_tests("scratch", "nightly").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].verdict, full::CUT_OFF);
}

#[test]
fn a_panic_in_a_guarded_thread_body_runs_its_cleanup_and_is_filed() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let mut cleared = 0;
    mason_daemon::bg::guarded(&d, "quiet body", || cleared += 1, || {});
    assert_eq!(cleared, 0, "no cleanup after a body that ended");
    mason_daemon::bg::guarded(
        &d,
        "panicking body",
        || cleared += 1,
        || {
            panic!("injected thread panic");
        },
    );
    assert_eq!(cleared, 1);
}

#[test]
fn a_panic_in_a_report_rollup_frees_its_key() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let rollup = d.report_rollup.clone();
    let r = catch_unwind(AssertUnwindSafe(|| {
        rollup.refresh("panics", || panic!("injected report panic"))
    }));
    assert!(r.is_err());
    // A key left as running would never be made again.
    let made = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let m = made.clone();
    rollup.answer("panics", move || {
        m.store(true, std::sync::atomic::Ordering::SeqCst);
        serde_json::json!({})
    });
    wait_for("the rollup to be made again", 30, || {
        made.load(std::sync::atomic::Ordering::SeqCst)
    });
}
