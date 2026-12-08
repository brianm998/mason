// SPDX-License-Identifier: GPL-3.0-or-later

//! The landing view says when a masond update drain holds the queues (#2048): a page line naming
//! the target and what it waits for, a hold on the project card, and a suffix on each queued
//! task, with a freeze showing both reasons.

use crate::support;
use mason_core::*;
use mason_daemon::update::{Wait, WaitBatch};
use support::lw::*;
use support::*;

#[test]
fn a_draining_daemon_says_so_on_the_page_the_card_and_each_queued_task() {
    let w = world(
        "window = \"600s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
        &[],
    );
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let view = || {
        let world = w.d.world().unwrap();
        mason_daemon::views::Ctx::new(&w.d, &world).landing("")
    };

    // Before the drain nothing is said.
    let v = view();
    assert!(v.drain.is_empty());
    assert!(v.cards.iter().all(|c| c.drain_hold.is_empty()));

    {
        let mut s = w.d.update_status.lock().unwrap();
        s.phase = "waiting for landing".into();
        s.target = Some("f1eef2be0aaaa".into());
        s.wait = Some(Wait {
            batches: vec![WaitBatch {
                project: "scratch".into(),
                id: 7,
                phase: "promoting".into(),
                ..Default::default()
            }],
            checks: vec!["#9 check (unit, marmot, 3 min)".into()],
            deadline: "19:48".into(),
            since_ms: 1_700_000_000_000,
        });
    }
    w.d.landing().set_draining(true);
    let t = w.task("t1", &[("x/1.txt", "1")]);
    wait_for("queued", 60, || w.d.landing().queued(pid).len() == 1);

    let v = view();
    assert!(v.drain.contains("f1eef2be"), "{}", v.drain);
    assert!(v.drain.contains("scratch #7 (promoting)"), "{}", v.drain);
    assert!(v.drain.contains("#9 check"), "{}", v.drain);
    assert!(v.drain.contains("19:48 regardless"), "{}", v.drain);
    assert!(v.drain_since_ms > 0);
    let card = v.cards.iter().find(|c| c.project == "scratch").unwrap();
    assert!(
        card.drain_hold
            .starts_with("not forming: held for the masond update"),
        "{}",
        card.drain_hold
    );
    let item = v.items.iter().find(|i| i.task == t.0).unwrap();
    assert!(item.why.ends_with("held: update"), "{}", item.why);

    // A freeze shows both reasons.
    w.d.store
        .set_freeze("scratch", "post-land suites red", Some(12), 1)
        .unwrap();
    let v = view();
    let card = v.cards.iter().find(|c| c.project == "scratch").unwrap();
    assert!(!card.drain_hold.is_empty());
    assert!(!card.freezes.is_empty());
    let item = v.items.iter().find(|i| i.task == t.0).unwrap();
    assert!(
        item.why.starts_with("frozen until #12 lands") && item.why.ends_with("held: update"),
        "{}",
        item.why
    );

    // Once the drain ends the hold is gone.
    w.d.landing().set_draining(false);
    let v = view();
    assert!(v.drain.is_empty());
    assert!(v.cards.iter().all(|c| c.drain_hold.is_empty()));
}
