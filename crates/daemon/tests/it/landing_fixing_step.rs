// SPDX-License-Identifier: GPL-3.0-or-later

//! #2988: fix-forward is a landing step of its own. No timing is asserted: every wait is for a
//! recorded fact.

use super::landing_fix_rung::{agent, batch, both_landed, fixture, pair};
use mason_daemon::views::Ctx;

#[test]
fn a_fix_forward_round_records_a_fixing_step() {
    let w = fixture(agent("echo repaired > repair"), false, false);
    let (a, b) = pair(&w, "left");
    both_landed(&w, a, b);
    let id = batch(&w).id;
    let steps = w.d.store.batch_steps(id).unwrap();
    let fixing: Vec<_> = steps.iter().filter(|s| s.step == "fixing").collect();
    assert_eq!(fixing.len(), 1, "{steps:?}");
    assert!(fixing[0].entered_at > 0);
    assert!(
        fixing[0].left_at.is_some_and(|l| l >= fixing[0].entered_at),
        "{:?}",
        fixing[0]
    );
    let world = w.d.world().unwrap();
    let detail = Ctx::new(&w.d, &world).batch_detail(id);
    let step = detail
        .steps
        .iter()
        .find(|s| s.id == "fixing")
        .expect("fixing in the detail steps");
    assert_eq!(step.name, "fixing (fix-forward)");
    assert!(step.entered_ms > 0 && step.left_ms >= step.entered_ms);
}
