// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1714: the owner's per-task "approve protected file changes". In owner mode a
//! protected-only change waits unless it was approved in advance; the flag never covers a
//! weakening finding; review mode ignores it. State is polled, never timed.

use crate::support;
use mason_core::*;
use mason_daemon::selfguard;
use support::lw::*;
use support::*;

const MATRIX: &str = "#[test]\nfn pairs() {\n    assert_eq!(a, 1);\n    assert_eq!(b, 2);\n}\n";
const GATE: &str = "crates/testing/src/verdict.rs";

fn world_in(mode: &str) -> W {
    let extra = if mode == "owner" {
        "[self]\nholds = \"owner\"\nreview = \"owner\"\n"
    } else {
        "[self]\nholds = \"review\"\n"
    };
    world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &move |_| extra.to_string(),
        &[
            ("crates/engine/tests/matrix.rs", MATRIX),
            ("crates/testing/src/verdict.rs", "// the verdict\n"),
            ("docs/notes.md", "notes\n"),
        ],
    )
}

fn owner(w: &W) -> String {
    w.d.cfg.owner_names[0].clone()
}

fn hold(w: &W, t: TaskId) -> Option<mason_store::HoldRow> {
    w.d.store.hold(t.0).unwrap()
}

fn detail(w: &W, t: TaskId) -> mason_protocol::TaskDetailView {
    let world = w.d.world().unwrap();
    mason_daemon::views::Ctx::new(&w.d, &world)
        .task_detail(t.0)
        .expect("task detail")
}

#[test]
fn flag_off_waits() {
    let w = world_in("owner");
    let t = w.task("edit a verdict", &[(GATE, "// a change\n")]);
    wait_for("the hold", 30, || hold(&w, t).is_some());
    assert_eq!(hold(&w, t).unwrap().approved_by, None);
    let d = detail(&w, t);
    assert!(!d.protected_approval);
    assert_eq!(d.holds, "owner");
    assert!(hold(&w, t).unwrap().reasons.contains(GATE));
    assert!(!w.landed(t));
}

#[test]
fn flag_on_lands_without_wait() {
    let w = world_in("owner");
    let t = w.task("edit a verdict", &[(GATE, "// a change\n")]);
    let effect = selfguard::set_protected_approval(&w.d, t, true, &owner(&w)).unwrap();
    assert_eq!(effect, "in effect: holds = owner");
    wait_for("it to land", 60, || w.landed(t));
    let h = hold(&w, t).expect("recorded");
    assert!(
        h.approved_by.as_deref().unwrap().ends_with("(in advance)"),
        "{:?}",
        h.approved_by
    );
    assert!(h.reasons.contains(GATE), "{}", h.reasons);
    assert!(detail(&w, t).protected_approval);
}

#[test]
fn toggle_releases_waiting_task() {
    let w = world_in("owner");
    let t = w.task("edit a verdict", &[(GATE, "// a change\n")]);
    wait_for("the hold", 30, || hold(&w, t).is_some());
    assert!(!w.landed(t));
    selfguard::set_protected_approval(&w.d, t, true, &owner(&w)).unwrap();
    wait_for("it to land", 60, || w.landed(t));
    let h = hold(&w, t).unwrap();
    assert!(h.approved_by.unwrap().ends_with("(in advance)"));
}

#[test]
fn non_owner_is_refused_and_flag_survives_restart() {
    let w = world_in("owner");
    let t = w.task("edit a verdict", &[(GATE, "// a change\n")]);
    wait_for("the hold", 30, || hold(&w, t).is_some());
    assert_eq!(
        selfguard::set_protected_approval(&w.d, t, true, "mallory")
            .unwrap_err()
            .0,
        403
    );
    assert_eq!(
        selfguard::set_protected_approval(&w.d, t, true, "")
            .unwrap_err()
            .0,
        403
    );
    assert!(w.d.store.protected_approval(t.0).unwrap().is_none());
    // Off again clears it; on survives a cleared hold (a retry of the task) and a reopened store.
    let me = owner(&w);
    selfguard::set_protected_approval(&w.d, t, true, &me).unwrap();
    selfguard::set_protected_approval(&w.d, t, false, &me).unwrap();
    assert!(w.d.store.protected_approval(t.0).unwrap().is_none());
    w.d.store.set_protected_approval(t.0, true, &me, 1).unwrap();
    w.d.store.clear_hold(t.0).unwrap();
    assert_eq!(w.d.store.protected_approval(t.0).unwrap(), Some(me.clone()));
    let reopened = mason_store::Store::open(w.d.cfg.store_path()).unwrap();
    assert_eq!(reopened.protected_approval(t.0).unwrap(), Some(me));
}

#[test]
fn weakening_still_waits_with_flag_on() {
    let w = world_in("owner");
    let t = w.task(
        "tidy a test",
        &[(
            "crates/engine/tests/matrix.rs",
            "#[test]\nfn pairs() {\n    assert_eq!(a, 1);\n}\n",
        )],
    );
    selfguard::set_protected_approval(&w.d, t, true, &owner(&w)).unwrap();
    wait_for("the hold", 30, || hold(&w, t).is_some());
    assert_eq!(hold(&w, t).unwrap().approved_by, None);
    assert!(!w.landed(t));
    assert!(selfguard::approve(&w.d, t, &owner(&w)).unwrap());
    wait_for("it to land", 60, || w.landed(t));
}

#[test]
fn review_mode_ignores_flag() {
    let w = world_in("review");
    let t = w.task("edit a verdict", &[(GATE, "// a change\n")]);
    let effect = selfguard::set_protected_approval(&w.d, t, true, &owner(&w)).unwrap();
    assert_eq!(effect, "none: holds = review (set explicitly)");
    wait_for("it to land", 60, || w.landed(t));
    assert_eq!(hold(&w, t).unwrap().approved_by.as_deref(), Some("review"));
}
