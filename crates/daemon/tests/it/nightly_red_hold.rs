// SPDX-License-Identifier: GPL-3.0-or-later

//! #2425: while a self project's nightly full test is red, a queued normal task waits with a
//! text that names the nightly and an urgent fix does not; a green nightly releases it, and the
//! owner's lift (which always expires) does too. No timing is asserted: rows carry fixed times
//! and the clock is an argument.

use crate::support;
use mason_core::*;
use mason_daemon::selfguard;
use support::lw::*;

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn record(w: &W, commit: &str, at: u64, verdict: &str) {
    record_as(w, commit, at, verdict, "nightly");
}

fn record_as(w: &W, commit: &str, at: u64, verdict: &str, trigger: &str) {
    let id =
        w.d.store
            .add_full_test(&mason_store::FullTestRow {
                project: "scratch".into(),
                schedule: "nightly".into(),
                commit: commit.into(),
                trigger: trigger.into(),
                started_ms: at,
                ..Default::default()
            })
            .unwrap();
    w.d.store.finish_full_test(id, at + 1, verdict, "").unwrap();
}

fn queued(w: &W, priority: Priority) -> Task {
    w.d.emit(EventKind::TaskFiled {
        project: pid(w),
        title: "later".into(),
        body: String::new(),
        priority,
        trust: TrustSource::Owner,
        explored: false,
        proposed: false,
        blockers: vec![],
        not_before: None,
    })
    .unwrap();
    let world = w.d.world().unwrap();
    let id = *world.tasks.keys().max().unwrap();
    world.tasks[&id].clone()
}

#[test]
fn a_red_nightly_holds_normal_tasks_and_a_green_one_releases_them() {
    let w = world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| "[self]\nholds = \"owner\"\nreview = \"owner\"\n".to_string(),
        &[("docs/notes.md", "notes\n")],
    );
    let now = mason_daemon::daemon::now_ms();
    record(&w, "redsha1234567", now - 1000, "red");
    let normal = queued(&w, Priority::Normal);
    let urgent = queued(&w, Priority::Urgent);
    let why = selfguard::nightly_hold_of(&w.d, &normal, now).expect("held");
    assert!(why.contains("nightly full test of redsha1"), "{why}");
    assert!(selfguard::nightly_hold_of(&w.d, &urgent, now).is_none());
    let world = w.d.world().unwrap();
    let text = w.d.queued_wait_text(&world, &world.tasks[&normal.id]);
    assert!(text.is_some_and(|t| t.contains("nightly")));

    // The owner's lift admits it, and expires.
    let owner = w.d.cfg.owner_names[0].clone();
    selfguard::set_nightly_lift(&w.d, pid(&w), 1, "testing", &owner, now).unwrap();
    assert!(selfguard::nightly_hold_of(&w.d, &normal, now + 1).is_none());
    assert!(selfguard::nightly_hold_of(&w.d, &normal, now + 3_600_001).is_some());
    assert!(selfguard::end_nightly_lift(&w.d, pid(&w), &owner).unwrap());
    assert!(selfguard::set_nightly_lift(&w.d, pid(&w), 25, "x", &owner, now).is_err());
    assert!(selfguard::set_nightly_lift(&w.d, pid(&w), 1, "x", "nobody", now).is_err());

    // A green nightly after it releases the task.
    record(&w, "greensha12345", now, "green");
    assert!(selfguard::nightly_hold_of(&w.d, &normal, now + 1).is_none());
}

#[test]
fn a_green_full_test_of_another_trigger_releases_a_red_nightly() {
    let w = world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| "[self]\nholds = \"owner\"\nreview = \"owner\"\n".to_string(),
        &[("docs/notes.md", "notes\n")],
    );
    let now = mason_daemon::daemon::now_ms();
    record(&w, "redsha1234567", now - 1000, "red");
    let normal = queued(&w, Priority::Normal);
    assert!(selfguard::nightly_hold_of(&w.d, &normal, now).is_some());
    record_as(&w, "greensha12345", now - 500, "green", "manual");
    assert!(selfguard::nightly_hold_of(&w.d, &normal, now).is_none());
    // A red one after that holds again.
    record_as(&w, "redsha2345678", now - 100, "red", "quiet");
    let why = selfguard::nightly_hold_of(&w.d, &normal, now).expect("held");
    assert!(why.contains("quiet full test of redsha2"), "{why}");
}
