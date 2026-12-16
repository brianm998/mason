// SPDX-License-Identifier: GPL-3.0-or-later

//! #2817: a stuck landing queue with an important task raises one testing-pause card per
//! episode; the owner's answers start the pause with the defaults or hide the card. No timing
//! is asserted: the thresholds are set low and the clock is passed in.

use crate::support;
use mason_core::*;
use mason_daemon::testing_pause_suggest::{self as sug, Thresholds};
use support::lw::*;
use support::*;

const TH: Thresholds = Thresholds {
    queue: 4,
    batch_ms: 0,
};

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn owner(w: &W) -> String {
    w.d.cfg.owner_names[0].clone()
}

fn urgent(w: &W, t: TaskId) {
    w.d.emit(EventKind::TrackerEdited {
        task: t,
        title: "urgent fix".into(),
        body: "x".into(),
        priority: Priority::Urgent,
    })
    .unwrap();
}

fn queue(w: &W, n: usize, hot: bool) {
    for i in 0..n {
        let files = [(format!("x/{i}.txt"), "1".to_string())];
        let f: Vec<(&str, &str)> = files
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        if hot && i == 0 {
            w.task_with(&format!("t{i}"), &f, urgent);
        } else {
            w.task(&format!("t{i}"), &f);
        }
    }
    wait_for("queued", 60, || w.d.landing().queued(pid(w)).len() == n);
}

fn world_slow() -> W {
    world("window = \"600s\"\nmax_size = 50\n", &[])
}

fn cards(w: &W, now: u64) -> usize {
    sug::cards(&w.d, now, &TH).len()
}

#[test]
fn a_stuck_queue_with_an_urgent_task_raises_one_card_once() {
    let w = world_slow();
    queue(&w, 5, true);
    let now = mason_daemon::daemon::now_ms();
    let c = sug::cards(&w.d, now, &TH);
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].1, "needs_you");
    // The same episode: the same card, never a second one.
    let again = sug::cards(&w.d, now + 1000, &TH);
    assert_eq!(again, c);
}

#[test]
fn a_stuck_queue_with_nothing_important_raises_no_card() {
    let w = world_slow();
    queue(&w, 5, false);
    assert_eq!(cards(&w, mason_daemon::daemon::now_ms()), 0);
}

#[test]
fn choosing_pause_starts_it_with_the_defaults_and_ends_the_card() {
    let w = world_slow();
    queue(&w, 5, true);
    let now = mason_daemon::daemon::now_ms();
    assert_eq!(cards(&w, now), 1);
    assert_eq!(
        sug::answer(&w.d, pid(&w), "pause", "nobody", now)
            .unwrap_err()
            .0,
        403
    );
    sug::answer(&w.d, pid(&w), "pause", &owner(&w), now).unwrap();
    let p = w.d.store.open_testing_pause(pid(&w).0).unwrap().unwrap();
    assert_eq!(p.scope, "landing");
    assert_eq!(p.set_kind, "until_empty");
    assert_eq!(p.expires_at, now + sug::HOURS * 3_600_000);
    assert_eq!(p.tasks.len(), 5);
    // Never while a pause is on.
    assert_eq!(cards(&w, now + 1000), 0);
}

#[test]
fn not_now_hides_the_card_for_four_hours_and_dont_ask_for_the_episode() {
    let w = world_slow();
    queue(&w, 5, true);
    let now = mason_daemon::daemon::now_ms();
    assert_eq!(cards(&w, now), 1);
    sug::answer(&w.d, pid(&w), "later", &owner(&w), now).unwrap();
    assert_eq!(cards(&w, now + sug::HIDE_MS - 1), 0);
    assert_eq!(cards(&w, now + sug::HIDE_MS), 1);
    sug::answer(&w.d, pid(&w), "episode", &owner(&w), now).unwrap();
    assert_eq!(cards(&w, now + 10 * sug::HIDE_MS), 0);
}
