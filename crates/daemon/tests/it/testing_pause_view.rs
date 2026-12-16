// SPDX-License-Identifier: GPL-3.0-or-later

//! #2814: the testing pause in the views. The landing card offers a Testing pause to the owner
//! when the queue looks stuck and says which threshold tripped; an active pause shows its counts;
//! `TESTING_PAUSE_OPTIONS` lists, per set kind, the task count and the important tasks. No timing
//! is asserted.

use crate::support;
use mason_core::*;
use mason_daemon::testing_pause;
use mason_daemon::views::Ctx;
use mason_protocol::{ProjectLanding, TestingPauseOptionsView};
use support::lw::*;
use support::*;

const HINT: &str = "testing_pause_hint = { tasks = 2 }\nwindow = \"600s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn card(w: &W, owner: bool) -> ProjectLanding {
    let world = w.d.world().unwrap();
    let mut ctx = Ctx::new(&w.d, &world);
    ctx.viewer_owner = owner;
    ctx.landing("")
        .cards
        .into_iter()
        .find(|c| c.project == "scratch")
        .unwrap()
}

fn options(w: &W) -> TestingPauseOptionsView {
    let world = w.d.world().unwrap();
    let ctx = Ctx::new(&w.d, &world);
    match ctx
        .view(
            mason_protocol::ViewKind::TestingPauseOptions,
            "scratch",
            0,
            "",
            0,
            0,
        )
        .and_then(|v| v.body)
    {
        Some(mason_protocol::view::Body::TestingPauseOptions(o)) => o,
        other => panic!("no options view: {other:?}"),
    }
}

fn queue(w: &W, n: usize) -> Vec<TaskId> {
    let t: Vec<TaskId> = (0..n)
        .map(|i| w.task(&format!("t{i}"), &[(&format!("x/{i}.txt"), "1")]))
        .collect();
    wait_for("queued", 60, || w.d.landing().queued(pid(w)).len() == n);
    t
}

#[test]
fn a_queue_over_the_threshold_offers_a_testing_pause_with_the_reason() {
    let w = world(HINT, &[]);
    // Empty: nothing to offer.
    let c = card(&w, true);
    assert!(!c.offer_testing_pause && c.offer_reason.is_empty());
    // At the threshold: not over it.
    queue(&w, 2);
    assert!(!card(&w, true).offer_testing_pause);
    w.task("t2", &[("x/2.txt", "1")]);
    wait_for("three queued", 60, || {
        w.d.landing().queued(pid(&w)).len() == 3
    });
    let c = card(&w, true);
    assert!(c.offer_testing_pause);
    assert!(c.offer_reason.contains("3 tasks"), "{}", c.offer_reason);
    assert!(c.offer_reason.contains("over 2"), "{}", c.offer_reason);
    // A viewer who is not the owner is never offered it.
    let c = card(&w, false);
    assert!(!c.offer_testing_pause && c.offer_reason.is_empty());
}

#[test]
fn an_active_pause_shows_its_counts_and_is_not_offered_again() {
    let w = world(HINT, &[]);
    queue(&w, 3);
    assert!(card(&w, true).testing_pause.is_none());
    let owner = w.d.cfg.owner_names[0].clone();
    let p = testing_pause::start(
        &w.d,
        pid(&w),
        "landing",
        "waiting",
        &[],
        2,
        "queue is long",
        &owner,
        mason_daemon::daemon::now_ms(),
    )
    .unwrap();
    let c = card(&w, true);
    let s = c.testing_pause.expect("state");
    assert!(s.active);
    assert_eq!(
        (s.scope.as_str(), s.set_kind.as_str()),
        ("landing", "waiting")
    );
    assert_eq!((s.set_size, s.landed, s.left), (3, 0, 3));
    assert_eq!(s.started_by, owner);
    assert_eq!(s.expires_at, p.expires_at);
    assert_eq!(s.batch_size, 10);
    assert!(!c.offer_testing_pause);
    assert!(options(&w).active);

    testing_pause::end(&w.d, pid(&w), Some(&owner), "owner").unwrap();
    let s = card(&w, true).testing_pause.expect("state");
    assert!(!s.active);
    assert_eq!(s.end_reason, "owner");
}

#[test]
fn the_options_list_counts_and_important_tasks_per_set_kind() {
    let w = world(HINT, &[]);
    let t = queue(&w, 3);
    let (urgent, normal) = (t[0], t[2]);
    w.d.emit(EventKind::TrackerEdited {
        task: urgent,
        title: "t0".into(),
        body: "x".into(),
        priority: Priority::Urgent,
    })
    .unwrap();
    let _ = normal;
    let o = options(&w);
    assert_eq!(o.project, "scratch");
    assert!(!o.active);
    let kinds: Vec<&str> = o.options.iter().map(|x| x.set_kind.as_str()).collect();
    assert_eq!(
        kinds,
        ["waiting", "waiting_and_testing", "until_empty", "list"]
    );
    let waiting = &o.options[0];
    assert_eq!(waiting.task_count, 3);
    assert_eq!(waiting.important.len(), 1);
    assert_eq!(waiting.important[0].task, urgent.0);
    assert_eq!(waiting.important[0].why, "urgent");
    assert_eq!(o.options[2].task_count, 3);
    assert!(o.options[1].task_count >= 3);
    // No batch has landed, so no times are measured.
    assert_eq!(
        (o.batches_measured, o.median_batch_ms, o.fast_track_batch_ms),
        (0, 0, 0)
    );
    assert_eq!(o.max_hours, 24);
}
