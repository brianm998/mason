// SPDX-License-Identifier: GPL-3.0-or-later

//! #3170: a member whose run ends (canceled, retried) leaves its batch at once. The batch's
//! running checks stop, the member is dropped and the rest are verified again in the same
//! batch, on the same base; the batch is not parked and does not wait for its runs to end.
//! Nothing here asserts a duration: each step waits for the state it names.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"3s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// `checks.sh` whose `integration` suite records each start in `log`, then blocks until the
/// file `gate` exists.
fn logged_gated_checks(gate: &std::path::Path, log: &std::path::Path) -> String {
    CHECKS.replacen(
        "echo \"1..1\"\n",
        &format!(
            "[ \"$n\" = integration ] && echo start >> {}\n[ \"$n\" = integration ] && while [ ! -f {} ] && kill -0 {owner} 2>/dev/null; do sleep 0.2; done\necho \"1..1\"\n",
            log.display(),
            gate.display(), owner = std::process::id()
        ),
        1,
    )
}

fn starts(log: &std::path::Path) -> usize {
    std::fs::read_to_string(log).map_or(0, |s| s.lines().count())
}

struct Run {
    w: W,
    t1: TaskId,
    t2: TaskId,
    batch: u64,
    gate: std::path::PathBuf,
    log: std::path::PathBuf,
}

/// Two tasks in one verifying batch whose integration run is held at the gate.
fn two_in_a_gated_batch() -> Run {
    let dir = tempfile::tempdir().unwrap().keep();
    let gate = dir.join("gate");
    let log = dir.join("starts");
    let w = world(TOML, &[("checks.sh", &logged_gated_checks(&gate, &log))]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("both tasks in one verifying batch", 90, || {
        w.d.store
            .batches(Some("scratch"), 5)
            .unwrap()
            .iter()
            .any(|b| b.finished_at.is_none() && b.phase == "verifying" && b.tasks.contains(','))
    });
    wait_for("the integration run to start", 90, || starts(&log) >= 1);
    let batch =
        w.d.store
            .batches(Some("scratch"), 5)
            .unwrap()
            .into_iter()
            .find(|b| b.finished_at.is_none())
            .unwrap()
            .id;
    Run {
        w,
        t1,
        t2,
        batch,
        gate,
        log,
    }
}

fn cancel(r: &Run, t: TaskId) {
    r.w.d
        .emit(EventKind::Canceled {
            task: t,
            delete_branch: false,
        })
        .unwrap();
}

#[test]
fn a_canceled_member_stops_its_batch_runs_and_the_rest_reform() {
    let r = two_in_a_gated_batch();
    cancel(&r, r.t1);
    // The gate is still shut: the batch noticed the departure without its run ending.
    wait_for("the batch to drop the canceled member", 90, || {
        r.w.d
            .store
            .batch(r.batch)
            .unwrap()
            .is_some_and(|b| b.note.contains("left the batch"))
    });
    assert!(!r.gate.exists());
    let row = r.w.d.store.batch(r.batch).unwrap().unwrap();
    assert!(
        row.finished_at.is_none(),
        "the batch went on: {}",
        row.phase
    );
    // The rest verify again in the same batch and land once the suite can pass.
    std::fs::write(&r.gate, "").unwrap();
    wait_for("the remaining member to land", 120, || r.w.landed(r.t2));
    assert!(!r.w.landed(r.t1));
    assert_eq!(state_of(&r.w.d, r.t1), State::Canceled);
    assert!(r.w.sent_back(r.t2).is_none());
}

#[test]
fn a_stacked_batch_is_not_restarted_by_a_member_leaving_ahead() {
    let r = two_in_a_gated_batch();
    cancel(&r, r.t1);
    wait_for("the batch to drop the canceled member", 90, || {
        r.w.d
            .store
            .batch(r.batch)
            .unwrap()
            .is_some_and(|b| b.note.contains("left the batch"))
    });
    // A departure is not a red or a park: no batch ended red, none was formed in its place
    // while it re-formed, and nobody was sent back.
    let rows = r.w.d.store.batches(Some("scratch"), 20).unwrap();
    assert_eq!(
        rows.iter().filter(|b| b.id > r.batch).count(),
        0,
        "{rows:?}"
    );
    assert!(r
        .w
        .d
        .store
        .recent_batch_outcomes("scratch", 10)
        .unwrap()
        .iter()
        .all(|red| !red));
    assert!(r.w.sent_back(r.t2).is_none());
    std::fs::write(&r.gate, "").unwrap();
    wait_for("the remaining member to land", 120, || r.w.landed(r.t2));
}

#[test]
fn results_on_trees_without_the_member_are_kept() {
    let r = two_in_a_gated_batch();
    cancel(&r, r.t1);
    wait_for("the batch to drop the canceled member", 90, || {
        r.w.d
            .store
            .batch(r.batch)
            .unwrap()
            .is_some_and(|b| b.note.contains("left the batch"))
    });
    std::fs::write(&r.gate, "").unwrap();
    wait_for("the remaining member to land", 120, || r.w.landed(r.t2));
    // One run stopped at the departure and one for the tree without the member: the rest of
    // the batch was not verified a third time.
    assert!(starts(&r.log) <= 2, "{} integration starts", starts(&r.log));
}
