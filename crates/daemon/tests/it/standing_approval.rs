// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2496: the owner's standing approval of protected-file changes in a project. A protected-only
//! change passes under a live grant, a waiting task is released, a weakening change still waits,
//! an expired or revoked grant asks again. State is polled and the clock is an argument.

use crate::support;
use mason_core::*;
use mason_daemon::selfguard;
use support::lw::*;
use support::*;

const MATRIX: &str = "#[test]\nfn pairs() {\n    assert_eq!(a, 1);\n    assert_eq!(b, 2);\n}\n";
const GATE: &str = "crates/testing/src/verdict.rs";

fn world_owner() -> W {
    world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| "[self]\nholds = \"owner\"\nreview = \"owner\"\n".to_string(),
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

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn hold(w: &W, t: TaskId) -> Option<mason_store::HoldRow> {
    w.d.store.hold(t.0).unwrap()
}

fn now() -> u64 {
    mason_daemon::daemon::now_ms()
}

#[test]
fn grant_releases_waiting_task_and_covers_new_ones_until_revoked() {
    let w = world_owner();
    let first = w.task("edit a verdict", &[(GATE, "// one\n")]);
    wait_for("the hold", 30, || hold(&w, first).is_some());
    assert_eq!(hold(&w, first).unwrap().approved_by, None);

    selfguard::set_standing_approval(&w.d, pid(&w), Some(1), &owner(&w), now()).unwrap();
    wait_for("the waiting task to land", 60, || w.landed(first));
    let by = hold(&w, first).unwrap().approved_by.unwrap();
    assert!(by.ends_with("(standing approval)"), "{by}");

    // A task filed after the grant passes without asking.
    let second = w.task("edit a verdict again", &[(GATE, "// two\n")]);
    wait_for("the new task to land", 60, || w.landed(second));
    assert!(hold(&w, second)
        .unwrap()
        .approved_by
        .unwrap()
        .ends_with("(standing approval)"));

    // Revoked: the next one asks.
    assert!(selfguard::end_standing_approval(&w.d, pid(&w), &owner(&w)).unwrap());
    assert!(!selfguard::end_standing_approval(&w.d, pid(&w), &owner(&w)).unwrap());
    let third = w.task("edit a verdict a third time", &[(GATE, "// three\n")]);
    wait_for("the third hold", 30, || hold(&w, third).is_some());
    assert_eq!(hold(&w, third).unwrap().approved_by, None);
    assert!(!w.landed(third));
}

#[test]
fn weakening_change_still_waits_under_a_grant() {
    let w = world_owner();
    selfguard::set_standing_approval(&w.d, pid(&w), None, &owner(&w), now()).unwrap();
    let t = w.task(
        "tidy a test",
        &[(
            "crates/engine/tests/matrix.rs",
            "#[test]\nfn pairs() {\n    assert_eq!(a, 1);\n}\n",
        )],
    );
    wait_for("the hold", 30, || hold(&w, t).is_some());
    assert_eq!(hold(&w, t).unwrap().approved_by, None);
    assert!(!w.landed(t));
}

#[test]
fn expired_grant_asks_and_expiry_is_recorded() {
    let w = world_owner();
    // A grant whose end has passed counts as none without anyone removing it.
    w.d.store
        .set_standing_approval(pid(&w).0, &owner(&w), 1, Some(2))
        .unwrap();
    assert!(w
        .d
        .store
        .standing_approval(pid(&w).0, now())
        .unwrap()
        .is_none());
    let t = w.task("edit a verdict", &[(GATE, "// one\n")]);
    wait_for("the hold", 30, || hold(&w, t).is_some());
    assert_eq!(hold(&w, t).unwrap().approved_by, None);
    assert!(!w.landed(t));
    // The sweep drops the stale row and records the end once.
    selfguard::expire_standing_approvals(&w.d, now());
    assert!(w
        .d
        .store
        .standing_approval_row(pid(&w).0)
        .unwrap()
        .is_none());
}

#[test]
fn grant_is_per_project_owner_only_and_limited_to_168_hours() {
    let w = world_owner();
    let me = owner(&w);
    assert_eq!(
        selfguard::set_standing_approval(&w.d, pid(&w), Some(1), "mallory", now())
            .unwrap_err()
            .0,
        403
    );
    assert_eq!(
        selfguard::end_standing_approval(&w.d, pid(&w), "")
            .unwrap_err()
            .0,
        403
    );
    for bad in [0, 169] {
        assert_eq!(
            selfguard::set_standing_approval(&w.d, pid(&w), Some(bad), &me, now())
                .unwrap_err()
                .0,
            400
        );
    }
    assert!(w
        .d
        .store
        .standing_approval_row(pid(&w).0)
        .unwrap()
        .is_none());
    selfguard::set_standing_approval(&w.d, pid(&w), Some(168), &me, 1000).unwrap();
    let s =
        w.d.store
            .standing_approval(pid(&w).0, 2000)
            .unwrap()
            .unwrap();
    assert_eq!(s.expires_at, Some(1000 + 168 * 3_600_000));
    // A grant for this project says nothing about another one.
    assert!(w
        .d
        .store
        .standing_approval(pid(&w).0 + 1, 2000)
        .unwrap()
        .is_none());
    // Live up to the end, none from it on.
    assert!(w
        .d
        .store
        .standing_approval(pid(&w).0, s.expires_at.unwrap() - 1)
        .unwrap()
        .is_some());
    assert!(w
        .d
        .store
        .standing_approval(pid(&w).0, s.expires_at.unwrap())
        .unwrap()
        .is_none());
}
