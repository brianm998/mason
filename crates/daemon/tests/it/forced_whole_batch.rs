// SPDX-License-Identifier: GPL-3.0-or-later

//! The batch tier's `whole_every` rule (#2388): every N landings the batch runs its suite whole
//! even while a known-red entry exists, and its green result, once landed, lifts that entry and
//! is recorded as a full test with trigger `batch`. A project whose queue sat idle for `max_age`
//! gets a forced whole run on the base tip.
//!
//! Real git, real suites, the real coordinator, as in `nightly_no_narrow_gate.rs`; no timing is
//! asserted (the rule's clock is read from rows this test writes with fixed ages).

use super::ci_schedule::{narrowing_world_landing, SUITES_SCHEDULE};
use crate::support::*;

const NIGHTLY: &str =
    "[schedule.nightly]\nkind = \"ci\"\nworkflow = \"full.yml\"\nrun_name = \"Full\"\nwhen_quiet = \"24h\"\n";

fn landing(rule: &str) -> String {
    format!(
        "window = \"1s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"cargo\"]\nnarrow = true\nwhole_every = {rule}\n"
    )
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[test]
fn the_second_batch_runs_whole_and_its_green_lifts_a_known_red_entry() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = narrowing_world_landing(
        &log,
        NIGHTLY,
        &landing("{ landings = 2, max_age = \"24h\" }"),
    );
    // The suite's only test is `ran`; it is on the ledger as red at the base.
    w.d.store
        .ledger_seen_red("cargo", "ran", "base", "oldbase", now_ms())
        .unwrap();

    let one = w.task("one", &[("crates/a/src/lib.rs", "// one\n")]);
    wait_for("the first task to land", 120, || w.landed(one));
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(!ran.contains("whole"), "the first batch narrows: {ran}");
    assert!(
        w.d.store.ledger().unwrap().iter().any(|r| r.test == "ran"),
        "nothing lifts from a narrowed run"
    );

    let two = w.task("two", &[("crates/a/src/lib.rs", "// two\n")]);
    wait_for("the second task to land", 120, || w.landed(two));
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(ran.lines().any(|l| l.contains("whole")), "{ran}");
    let notes: Vec<String> =
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .into_iter()
            .map(|b| b.note)
            .collect();
    assert!(
        notes.iter().any(|n| n.contains("forced whole run")),
        "{notes:?}"
    );
    wait_for("the entry to be lifted", 60, || {
        !w.d.store.ledger().unwrap().iter().any(|r| r.test == "ran")
    });
    let rows = w.d.store.full_tests("scratch", "nightly").unwrap();
    assert!(
        rows.iter()
            .any(|r| r.trigger == "batch" && r.verdict == "green" && !r.commit.is_empty()),
        "{rows:?}"
    );
}

#[test]
fn an_idle_project_past_max_age_gets_a_forced_whole_run_on_the_base_tip() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = narrowing_world_landing(
        &log,
        SUITES_SCHEDULE,
        &landing("{ landings = 100, max_age = \"1h\" }"),
    );
    // The last whole run is three hours old; no batch has formed.
    let id =
        w.d.store
            .add_full_test(&mason_store::FullTestRow {
                project: "scratch".into(),
                schedule: "nightly".into(),
                commit: "oldsha".into(),
                trigger: "nightly".into(),
                started_ms: now_ms() - 3 * 3_600_000,
                ..Default::default()
            })
            .unwrap();
    w.d.store
        .finish_full_test(id, now_ms() - 3 * 3_600_000 + 1, "green", "")
        .unwrap();
    mason_daemon::whole_every::tick(&w.d);
    wait_for("the forced whole run", 120, || {
        w.d.store
            .full_tests("scratch", "nightly")
            .unwrap()
            .iter()
            .any(|r| r.trigger == "batch" && r.finished_ms > 0)
    });
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(ran.lines().any(|l| l.contains("whole")), "{ran}");
    let rows = w.d.store.full_tests("scratch", "nightly").unwrap();
    let row = rows.iter().find(|r| r.trigger == "batch").unwrap();
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let p = w.d.project(pid).unwrap();
    let tip = mason_landing::git::run(&p.path, &["rev-parse", &p.base_ref()]).unwrap();
    assert_eq!(row.commit, tip.trim());
}
