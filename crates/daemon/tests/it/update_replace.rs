// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #3033: a newer `mason update` replaces a built update that waits for landing, so one takeover
//! runs the newest commit. The takeover itself is an `exec` that would replace the test process,
//! so the waiting is driven in-process with [`update::drain_for`] (what `drain_and_take_over`
//! calls before it execs) and the commit it returns is the one the takeover would run. The
//! batch that holds the wait is a fake check that ends when the test says so; no duration is
//! asserted.

use crate::support;
use mason_daemon::update::{self, Request};
use std::time::Duration;
use support::lw::*;
use support::*;

const LANDING: &str = "window = \"0s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

fn phase(w: &W) -> String {
    w.d.update_status.lock().unwrap().phase.clone()
}

fn log(w: &W) -> String {
    w.d.update_status.lock().unwrap().log.join("\n")
}

fn sha_req(sha: &str) -> Request {
    Request {
        sha: Some(sha.into()),
        ..Default::default()
    }
}

/// A world with a source of `files.len()` commits, where the update to `built` is built and
/// tested and a check holds the wait. Returns the thread that waits.
fn waiting(
    files: &[&[(&str, &str)]],
    built: usize,
) -> (W, crate::update::Src, std::thread::JoinHandle<String>) {
    let w = world(LANDING, &[]);
    let src = crate::update::source(&w.s, files);
    let sha = update::run(&w.d, &sha_req(&src.shas[built])).expect("the first update builds");
    w.d.live.enter_check(1291, 7, "exit-scripts", 0);
    w.d.live.begin_check(1291, 7, "", 0);
    let d = w.d.clone();
    let h = std::thread::spawn(move || update::drain_for(&d, &sha, Duration::from_secs(3600)));
    wait_for("the update to wait", 60, || {
        phase(&w) == "waiting for landing"
    });
    (w, src, h)
}

#[test]
fn a_newer_update_replaces_one_waiting_for_landing_and_one_takeover_runs_it() {
    let (w, src, h) = waiting(&[&[], &[]], 0);
    let said = update::accept_replacement(&w.d, sha_req(&src.shas[1])).unwrap();
    assert!(
        said.contains("replaces the waiting update to") && said.contains(&src.shas[0][..12]),
        "{said}"
    );
    // The replacement is built and tested while landing stays drained and the wait goes on.
    wait_for(
        "the replacement to be held in place of the first",
        120,
        || w.d.update_status.lock().unwrap().holding.as_deref() == Some(src.shas[1].as_str()),
    );
    assert!(w.d.landing().draining());
    assert!(!h.is_finished());
    assert!(
        log(&w).contains("takes the place of the waiting update"),
        "{}",
        log(&w)
    );
    w.d.live.leave(mason_daemon::livework::Kind::Check, 1291, 7);
    assert_eq!(h.join().unwrap(), src.shas[1]);
    assert!(w.d.update_status.lock().unwrap().holding.is_none());
    w.d.landing().set_draining(false);
}

#[test]
fn a_replacement_that_fails_to_build_leaves_the_waiting_update_to_take_over() {
    let (w, src, h) = waiting(&[&[], &[("selftest-fails", "x")]], 0);
    update::accept_replacement(&w.d, sha_req(&src.shas[1])).unwrap();
    wait_for("the failure to be reported", 120, || {
        w.d.update_status.lock().unwrap().error.is_some()
    });
    let s = w.d.update_status.lock().unwrap().clone();
    let why = s.error.unwrap();
    assert!(
        why.contains("the replacement to") && why.contains("failed") && why.contains("goes ahead"),
        "{why}"
    );
    assert!(!s.replacing);
    let rt = update::Runtimes::new(&w.d.cfg.data_dir);
    wait_for("the alert to be left", 120, || rt.alert().is_some());
    assert!(
        rt.alert().is_some_and(|a| a.contains("the replacement to")),
        "{:?}",
        rt.alert()
    );
    // The first update is still waiting and takes over once the batch ends.
    wait_for("the wait to be shown again", 60, || {
        phase(&w) == "waiting for landing"
    });
    w.d.live.leave(mason_daemon::livework::Kind::Check, 1291, 7);
    assert_eq!(h.join().unwrap(), src.shas[0]);
    w.d.landing().set_draining(false);
}

#[test]
fn an_older_commit_does_not_replace_a_waiting_update() {
    let (w, src, h) = waiting(&[&[], &[]], 1);
    let why = update::accept_replacement(&w.d, sha_req(&src.shas[0])).unwrap_err();
    assert!(
        why.contains("ancestor") && why.contains("--rollback"),
        "{why}"
    );
    assert!(w.d.update_replace.lock().unwrap().is_none());
    assert_eq!(phase(&w), "waiting for landing");
    w.d.live.leave(mason_daemon::livework::Kind::Check, 1291, 7);
    assert_eq!(h.join().unwrap(), src.shas[1]);
    w.d.landing().set_draining(false);
}

#[test]
fn update_now_while_a_replacement_builds_takes_over_with_the_waiting_update() {
    let (w, src, h) = waiting(&[&[], &[]], 0);
    // The replacement waits for the compile slot, so it is still building when the owner acts.
    w.d.broker.set_limit("compile", 1).unwrap();
    let uses = std::collections::BTreeMap::from([("compile".to_string(), 1u32)]);
    let _slot = mason_daemon::remote::fallback_lease(&w.d, "scratch", None, &uses, "holder")
        .unwrap()
        .expect("a lease");
    update::accept_replacement(&w.d, sha_req(&src.shas[1])).unwrap();
    wait_for("the replacement to be building", 60, || {
        w.d.update_status.lock().unwrap().replacing
    });
    update::update_now(&w.d).unwrap();
    assert_eq!(h.join().unwrap(), src.shas[0]);
    assert!(log(&w).contains("replacement"), "{}", log(&w));
    assert!(!w.d.update_status.lock().unwrap().replacing);
    w.d.landing().set_draining(false);
}
