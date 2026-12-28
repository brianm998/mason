// SPDX-License-Identifier: GPL-3.0-or-later

//! #3030: Land now is per task. On one member of a running batch it takes that member out to
//! land alone; the batch stops its suites for everyone only when every member carries the mark.
//! The batch is held verifying by an open batch row, so nothing here asserts a duration.

use crate::support;
use mason_core::*;
use mason_daemon::suites::{Members, LAND_NOW_RUNNING};
use support::lw::*;

const TOML: &str =
    "window = \"600s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

fn two_members() -> (W, TaskId, TaskId, u64) {
    let w = world(
        TOML,
        &[("checks.sh", "#!/bin/sh\necho \"1..1\"\necho \"ok 1 - x\"\n")],
    );
    // No coordinator: the batch row below is written by hand, and a coordinator's first pass
    // abandons an unfinished row it did not write. A task's land step starts one, on its own
    // thread, so on a busy machine that pass ran after the row was in.
    mason_daemon::attention::pause(&w.d, "scratch", "landing", "test", 3600).unwrap();
    let a = w.task("one", &[("x/one.integration", "1")]);
    let b = w.task("two", &[("x/two.integration", "1")]);
    let id =
        w.d.store
            .add_batch(
                "scratch",
                &format!("{},{}", a.0, b.0),
                mason_daemon::daemon::now_ms(),
            )
            .unwrap();
    w.d.store
        .set_batch(id, "verifying", "", "", "", "", false, 1)
        .unwrap();
    (w, a, b, id)
}

fn mark(w: &W, t: TaskId) {
    w.d.store
        .set_landing_flag(
            t.0,
            LAND_NOW_RUNNING,
            "brian",
            mason_daemon::daemon::now_ms(),
            None,
            None,
        )
        .unwrap();
}

fn members(a: TaskId, b: TaskId) -> Members {
    Members {
        tasks: vec![a, b],
        project: "scratch".into(),
        ..Default::default()
    }
}

#[test]
fn land_now_on_one_member_lands_it_alone_and_the_others_keep_verifying() {
    let (w, a, b, id) = two_members();
    mark(&w, a);
    let m = members(a, b);
    // The batch does not stop its suites for everyone: no debt is owed. It yields at the next
    // boundary (`Members::forced`) and says the marked one lands alone while the others are
    // verified again as a smaller batch (merge of #3030 with #2742's yield).
    assert!(m.land_now(&w.d).is_none());
    let why = m
        .stop_running(&w.d, "integration")
        .expect("the batch yields");
    assert!(
        why.contains("lands alone") && why.contains("verified again in a smaller batch"),
        "{why}"
    );
    assert_eq!(m.land_now_split(&w.d), vec![a]);
    assert!(w.d.store.debts(Some(b.0), true).unwrap().is_empty());
    // The batch's row is still the one the other member verifies in.
    let rows = w.d.store.batches(None, 100).unwrap();
    let row = rows.iter().find(|r| r.id == id).unwrap();
    assert!(row.finished_at.is_none() && row.tasks.contains(&b.0.to_string()));
    // The marked member stays flagged, so the queue gives it a batch of its own.
    assert_eq!(
        w.d.store.landing_flag(a.0).unwrap().as_deref(),
        Some(LAND_NOW_RUNNING)
    );
}

#[test]
fn land_now_on_every_member_stops_the_batch_as_before() {
    let (w, a, b, _id) = two_members();
    mark(&w, a);
    mark(&w, b);
    let m = members(a, b);
    assert!(m.land_now(&w.d).is_some());
    assert!(m.stop_running(&w.d, "integration").is_some());
    assert!(m.land_now_split(&w.d).is_empty());
}

#[test]
fn land_now_on_a_member_says_which_members_keep_verifying() {
    let (w, a, b, id) = two_members();
    mark(&w, a);
    let n = mason_daemon::http::land_now_outcome(&w.d, a.0, true);
    assert!(
        n.contains(&format!("taken out of batch #{id} and landed alone")),
        "{n}"
    );
    assert!(n.contains(&format!("#{} go on verifying", b.0)), "{n}");
    assert!(!n.contains("stops its remaining testing"), "{n}");
}
