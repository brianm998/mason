// SPDX-License-Identifier: GPL-3.0-or-later

//! #1673: `verify = "after"`. A task whose test step ran on the base as it stands lands alone
//! with only lint and a build, and the heavy tiers run on the new tip. A red post-land run holds
//! admissions and files one task; a green one lifts the hold; a stale base batches as before.
//!
//! Real git, real suites, the real coordinator, as in `landing_floor.rs`; no timing is asserted.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

fn toml(verify: &str) -> String {
    format!(
        "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\n{verify}\n\
         [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
         [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
    )
}

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn batch_notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 50)
        .unwrap()
        .into_iter()
        .map(|b| b.note)
        .collect()
}

fn filed(w: &W, what: &str) -> usize {
    w.d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter(
            |e| matches!(&e.event.kind, EventKind::TaskFiled { title, .. } if title.contains(what)),
        )
        .count()
}

fn alone(w: &W) -> usize {
    batch_notes(w)
        .iter()
        .filter(|n| n.contains(mason_daemon::landing::LANDED_ALONE))
        .count()
}

#[test]
fn a_qualifying_task_lands_alone_and_the_post_land_run_is_green() {
    let w = world_built(&toml("verify = \"after\""), &[]);
    let a = w.task("one", &[("a/x.txt", "1")]);
    wait_for("it to land", 300, || w.landed(a));
    assert!(w.on_main("a/x.txt"));
    assert_eq!(alone(&w), 1, "{:?}", batch_notes(&w));
    assert!(w.d.landing().post_land_hold(pid(&w)).is_none());
}

#[test]
fn a_red_post_land_run_holds_admissions_files_one_task_and_a_green_run_lifts_the_hold() {
    let w = world_built(&toml("verify = \"after\""), &[]);
    // Red on `integration` until `cure.txt` is in the tree.
    let bad = w.task("breaks integration", &[("stale.a", "1"), ("stale.b", "1")]);
    wait_for("it to land", 300, || w.landed(bad));
    wait_for("the hold", 300, || {
        w.d.landing().post_land_hold(pid(&w)).is_some()
    });
    wait_for("the fix task", 60, || filed(&w, "Fix or revert") == 1);
    // A named red holds only while it has no live fix (#4343): cancel the one filed.
    wait_for("the hold to name its fix", 60, || {
        w.d.landing()
            .post_land_hold(pid(&w))
            .is_some_and(|h| h.fix.is_some())
    });
    let fix = w.d.landing().post_land_hold(pid(&w)).unwrap().fix.unwrap();
    w.d.emit(EventKind::Canceled {
        task: TaskId(fix),
        delete_branch: false,
    })
    .unwrap();
    assert!(batch_notes(&w)
        .iter()
        .any(|n| n.contains(mason_daemon::landing::POST_LAND_RED)));
    // A normal task is held, an urgent one is not.
    let queued = |priority| {
        w.d.emit(EventKind::TaskFiled {
            project: pid(&w),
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
    };
    assert!(w
        .d
        .post_land_admission_hold(&queued(Priority::Normal))
        .is_some());
    assert!(w
        .d
        .post_land_admission_hold(&queued(Priority::Urgent))
        .is_none());
    // The fix lands (through the batch path, as the base is held) and the hold lifts.
    let cure = w.task("cures it", &[("cure.txt", "1")]);
    wait_for("the cure to land", 300, || w.landed(cure));
    wait_for("the hold to lift", 120, || {
        w.d.landing().post_land_hold(pid(&w)).is_none()
    });
    assert_eq!(filed(&w, "Fix or revert"), 1);
}

#[test]
fn a_task_on_a_stale_base_goes_through_the_batch_path() {
    let w = world_built(&toml("verify = \"after\""), &[]);
    let t = w.task_with("touches a", &[("a/x.txt", "1")], |w, _| {
        // The base moves in the file the task changes before the task is queued.
        w.s.push_files(&[("a/x.txt", "base moved\n")], "base moves");
    });
    wait_for("it to be sent back or to land", 300, || {
        w.landed(t) || w.sent_back(t).is_some()
    });
    assert_eq!(alone(&w), 0, "{:?}", batch_notes(&w));
}

#[test]
fn verify_before_is_unchanged() {
    let w = world_built(&toml("verify = \"before\""), &[]);
    let a = w.task("one", &[("a/x.txt", "1")]);
    wait_for("it to land", 300, || w.landed(a));
    assert_eq!(alone(&w), 0);
    assert!(w.d.landing().post_land_hold(pid(&w)).is_none());
}

#[test]
fn two_tasks_land_one_at_a_time_and_a_planted_red_in_the_second_holds_and_files() {
    let w = world_built(&toml("verify = \"after\""), &[]);
    let one = w.task("fine", &[("a/one.txt", "1")]);
    wait_for("the first to land", 300, || w.landed(one));
    let two = w.task("planted red", &[("stale.a", "1"), ("stale.b", "1")]);
    wait_for("the second to land", 300, || w.landed(two));
    assert_eq!(alone(&w), 2, "{:?}", batch_notes(&w));
    wait_for("the hold", 300, || {
        w.d.landing().post_land_hold(pid(&w)).is_some()
    });
    wait_for("the fix task", 60, || filed(&w, "Fix or revert") == 1);
}

/// A world held after a landing red on `integration`, with the fix it filed still live.
fn held_with_live_fix() -> W {
    let w = world_built(&toml("verify = \"after\""), &[]);
    let bad = w.task("breaks integration", &[("stale.a", "1"), ("stale.b", "1")]);
    wait_for("it to land", 300, || w.landed(bad));
    wait_for("the hold to name its fix", 300, || {
        w.d.landing()
            .post_land_hold(pid(&w))
            .is_some_and(|h| h.fix.is_some())
    });
    wait_for("the post-land run to be over", 300, || {
        w.d.store.postland_pending().unwrap().is_empty()
    });
    w
}

#[test]
fn a_task_that_does_not_run_the_red_test_lands_alone() {
    let w = held_with_live_fix();
    // `a/**` impacts `alpha` only, so this change does not run the red `integration`.
    let t = w.task("elsewhere", &[("a/x.txt", "1")]);
    wait_for("it to land", 300, || w.landed(t));
    assert_eq!(alone(&w), 2, "{:?}", batch_notes(&w));
}

#[test]
fn a_task_whose_pick_is_unknown_takes_the_batch_path_under_a_hold() {
    let w = held_with_live_fix();
    // A path no impact rule names selects every suite, the red one among them.
    let t = w.task("anywhere", &[("z.txt", "1"), ("cure.txt", "1")]);
    wait_for("it to land", 300, || w.landed(t));
    assert_eq!(alone(&w), 1, "{:?}", batch_notes(&w));
}
