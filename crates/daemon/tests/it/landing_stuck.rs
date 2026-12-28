// SPDX-License-Identifier: GPL-3.0-or-later

//! #2659: stuck is judged per landing step, the reason names the step, and a `landing-stuck`
//! alert is raised once. The batch is a recorded one (as in `landing_progress.rs`) whose
//! conflict resolver never finishes; the clock is driven through `Ctx::at`, so nothing sleeps
//! and no timing is asserted. Display and an alert only: no verdict changes.

use crate::support;
use mason_daemon::batch_progress as bp;
use support::lw::*;

const TOML: &str =
    "window = \"2s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";
const MIN: u64 = 60_000;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// Step notes and the stuck tracker are process-wide lists keyed by the batch id, and every
/// daemon's store counts from 1, so any other test in the binary that records a batch writes
/// under the same ids (and can overwrite a note between a write and the read below). Ended
/// batches of another project use up the low ids: this module's batches get ids no other test
/// reaches (`landing_progress.rs` stops at 40; these start past 300).
fn own_batch_ids(w: &W) {
    if !w.d.store.batches(Some("other"), 1).unwrap().is_empty() {
        return;
    }
    for _ in 0..300 {
        let id = w.d.store.add_batch("other", "", 1).unwrap();
        w.d.store
            .set_batch(id, "landed", "", "", "", "", true, 1)
            .unwrap();
    }
}

/// A live batch in `step`, entered `ago` ms before `at`.
fn live_batch(w: &W, step: &str, at: u64, ago: u64) -> u64 {
    own_batch_ids(w);
    let st = &w.d.store;
    let b = st.add_batch("scratch", "1,2,3", at).unwrap();
    st.set_batch(b, "merged", "", "", "", "", false, at)
        .unwrap();
    st.add_batch_step(b, step, 1, at - ago).unwrap();
    b
}

/// The batch line as of `at`, judging (and so observing) once.
fn line_at(w: &W, id: u64, at: u64) -> mason_protocol::BatchLine {
    let world = w.d.world().unwrap();
    mason_daemon::views::Ctx::new(&w.d, &world)
        .at(at)
        .landing("")
        .batches
        .into_iter()
        .find(|b| b.id == id)
        .expect("the batch is on the landing page")
}

fn sweep_at(w: &W, at: u64) {
    let world = w.d.world().unwrap();
    mason_daemon::views::Ctx::new(&w.d, &world)
        .at(at)
        .sweep_stuck();
}

fn stuck_alerts(w: &W, batch: u64) -> Vec<String> {
    w.d.landing()
        .attention()
        .into_iter()
        .filter(|(k, _, _)| k.ends_with(&format!("landing-stuck:b{batch}")))
        .map(|(_, _, text)| text)
        .collect()
}

/// A conflict resolver that never finishes: the same note, polled again and again.
fn resolver_note(b: u64) {
    let asm = mason_landing::batch::AsmProgress {
        total: 3,
        done: 1,
        conflicts: 1,
        running: vec![(2, "x/a.txt".into())],
        ..Default::default()
    };
    let (done, total, detail) = bp::merging_note(&asm, &[1, 2, 3], 60);
    bp::set_note(b, "merging", &detail, Some((done, total, "members", false)));
}

#[test]
fn a_resolver_that_never_finishes_is_stuck_in_merging_and_alerts_once() {
    let _turn = support::BATCH_TURN
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let w = world(TOML, &[]);
    let t0 = now();
    let b = live_batch(&w, "merging", t0, 50 * MIN);
    resolver_note(b);
    // First sight: nothing is known to be older than the look itself.
    let l = line_at(&w, b, t0);
    assert_ne!(l.severity, "stuck", "{l:?}");
    // The same data, polled again 12 minutes on, is no progress.
    resolver_note(b);
    let l = line_at(&w, b, t0 + 12 * MIN);
    assert_eq!(l.severity, "stuck", "{l:?}");
    assert_eq!(l.stuck_step, "merging");
    assert!(
        l.severity_reason
            .starts_with("stuck in merging: resolving conflicts in #2"),
        "{}",
        l.severity_reason
    );
    assert!(
        l.severity_reason.contains("12 min"),
        "{}",
        l.severity_reason
    );
    // The alert is raised once, however often it is swept.
    sweep_at(&w, t0 + 12 * MIN);
    sweep_at(&w, t0 + 13 * MIN);
    let alerts = stuck_alerts(&w, b);
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    assert!(alerts[0].contains("stuck in merging"), "{alerts:?}");
    // A change of the figure is progress: not stuck, and the alert goes.
    let asm = mason_landing::batch::AsmProgress {
        total: 3,
        done: 2,
        ..Default::default()
    };
    let (done, total, detail) = bp::merging_note(&asm, &[1, 2, 3], 60);
    bp::set_note(b, "merging", &detail, Some((done, total, "members", false)));
    let l = line_at(&w, b, t0 + 14 * MIN);
    assert_ne!(l.severity, "stuck", "{l:?}");
    assert!(l.stuck_step.is_empty());
    sweep_at(&w, t0 + 14 * MIN);
    assert!(stuck_alerts(&w, b).is_empty());
}

#[test]
fn the_alert_clears_when_the_batch_moves_to_the_next_step() {
    let _turn = support::BATCH_TURN
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let w = world(TOML, &[]);
    let t0 = now();
    let b = live_batch(&w, "merging", t0, MIN);
    resolver_note(b);
    line_at(&w, b, t0);
    line_at(&w, b, t0 + 12 * MIN);
    sweep_at(&w, t0 + 12 * MIN);
    assert_eq!(stuck_alerts(&w, b).len(), 1);
    w.d.store.end_batch_step(b, "done", t0 + 13 * MIN).unwrap();
    w.d.store
        .add_batch_step(b, "lint", 1, t0 + 13 * MIN)
        .unwrap();
    bp::enter_note(b, "lint");
    sweep_at(&w, t0 + 14 * MIN);
    assert!(stuck_alerts(&w, b).is_empty());
}

#[test]
fn a_ci_alert_that_covers_the_batch_keeps_the_stuck_alert_off() {
    let _turn = support::BATCH_TURN
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let w = world(TOML, &[]);
    let t0 = now();
    let b = live_batch(&w, "merging", t0, MIN);
    resolver_note(b);
    let pid =
        *w.d.projects()
            .iter()
            .find(|(_, p)| p.id == "scratch")
            .unwrap()
            .0;
    w.d.landing()
        .raise(pid, &format!("ci-stuck:b{b}"), "landing", "CI is stuck");
    line_at(&w, b, t0);
    line_at(&w, b, t0 + 12 * MIN);
    sweep_at(&w, t0 + 12 * MIN);
    assert!(stuck_alerts(&w, b).is_empty());
}

#[test]
fn a_step_without_history_is_stuck_after_thirty_minutes_and_a_batch_behind_it_says_so() {
    let _turn = support::BATCH_TURN
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let w = world(TOML, &[]);
    let t0 = now();
    // A conflict-free step with no figure: the CI wait, with nothing recorded before.
    let ahead = live_batch(&w, "lint", t0, 31 * MIN);
    let l = line_at(&w, ahead, t0);
    assert_eq!(l.severity, "stuck", "{l:?}");
    assert_eq!(l.stuck_step, "lint");
    // A batch stacked behind it inherits the state, naming batch and step.
    let behind = live_batch(&w, "waiting_ahead", t0, MIN);
    bp::set_note(
        behind,
        "waiting_ahead",
        &bp::ahead_text(ahead, Some("Lint")),
        None,
    );
    let l = line_at(&w, behind, t0);
    assert_eq!(l.severity, "stuck", "{l:?}");
    assert_eq!(
        l.severity_reason,
        format!("waiting behind batch #{ahead}, which is stuck in lint")
    );
}
