// SPDX-License-Identifier: GPL-3.0-or-later

//! #3554: a red verify run is triaged before the batch is called red. A test that passes when
//! rerun alone is flaky, a test in the known-red ledger is red at the base: neither makes the
//! batch red. Only a red that reproduced and is not known at the base finds the cause. A flaky
//! test that also fails alone files one fix task, however many batches see it.

use crate::support;
use mason_daemon::knownred::Known;
use mason_daemon::landing_triage::{classify, file_flaky, still_red, triage, Errors, Named};
use support::*;

fn named(rows: &[(&str, &[&str])]) -> Named {
    rows.iter()
        .map(|(s, t)| (s.to_string(), t.iter().map(|x| x.to_string()).collect()))
        .collect()
}

fn no_ledger(_: &str) -> Vec<Known> {
    vec![]
}

#[test]
fn a_test_that_passes_on_rerun_does_not_make_the_batch_red() {
    let failing = named(&[("unit", &["a::b", "c::d"])]);
    let t = classify(&failing, &Named::new(), &no_ledger);
    assert!(!t.batch_red());
    assert_eq!(t.flaky_count(), 2);
    assert_eq!(t.note(), "triage: 2 flaky: not this batch's");
    // Decision 2625: the pass alone lands nothing until its confirming run is green.
    assert!(!t.clears(false, false));
    assert!(t.clears(true, false));
}

#[test]
fn a_test_red_at_the_base_does_not_make_the_batch_red() {
    let failing = named(&[("unit", &["a::b", "c::d"])]);
    let still = named(&[("unit", &["a::b", "c::d"])]);
    let ledger = |suite: &str| {
        assert_eq!(suite, "unit");
        vec![
            Known {
                test: "a::b".into(),
                fix: Some("task #7".into()),
                ..Default::default()
            },
            Known {
                test: "c::d".into(),
                fix: None,
                ..Default::default()
            },
        ]
    };
    let t = classify(&failing, &still, &ledger);
    assert!(!t.batch_red());
    assert_eq!(t.base_count(), 2);
    assert!(t.clears(false, false));
    // The suite stopped at its first failing binary: the tests after it never ran.
    assert!(!t.clears(false, true));
    // One flaky and one red at the base, as the batch note says it.
    let failing = named(&[("unit", &["a::b", "c::d"])]);
    let still = named(&[("unit", &["a::b"])]);
    let t = classify(&failing, &still, &ledger);
    assert!(!t.batch_red());
    assert_eq!(t.note(), "triage: 1 flaky, 1 red at base: not this batch's");
}

#[test]
fn a_base_ledger_entry_excuses_only_the_error_it_records() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let now = mason_daemon::daemon::now_ms();
    d.store
        .ledger_seen_red_with(
            "unit",
            "a::b",
            "base",
            "oldbase",
            now,
            "assertion failed: left == right",
            "scratch",
            now + 60_000,
        )
        .unwrap();
    let failing = named(&[("unit", &["a::b"])]);
    let said = |line: &str| -> Errors {
        [("unit".to_string(), vec![("a::b".to_string(), line.into())])].into()
    };
    let same = said("assertion failed: left == right");
    assert!(!triage(&d, &[], &failing, &failing, &same).batch_red());
    let other = said("index out of bounds");
    assert!(triage(&d, &[], &failing, &failing, &other).batch_red());
}

#[test]
fn a_reproduced_red_green_at_the_base_finds_the_cause() {
    let failing = named(&[("unit", &["a::b", "c::d", "e::f"])]);
    let still = named(&[("unit", &["a::b", "c::d"])]);
    let ledger = |_: &str| {
        vec![Known {
            test: "a::b".into(),
            ..Default::default()
        }]
    };
    let t = classify(&failing, &still, &ledger);
    assert!(t.batch_red());
    assert_eq!(t.real, named(&[("unit", &["c::d"])]));
    assert_eq!(t.flaky_count(), 1);
    assert_eq!(t.base_count(), 1);
}

#[test]
fn a_flaky_test_files_one_fix_task_not_one_per_batch() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let flaky = named(&[("unit", &["a::b"])]);
    // Only a test that also failed when run alone gets a task (decision 4786).
    let now = mason_daemon::daemon::now_ms();
    mason_daemon::runs_alone::note_failed_alone(&d.store, "scratch", "unit", "a::b", now);
    let first = file_flaky(&d, pid, 1, &flaky);
    let second = file_flaky(&d, pid, 2, &flaky);
    assert_eq!(first.len(), 1);
    let id = first[0].2.expect("a task is filed");
    assert_eq!(second[0].2, Some(id));
    let title = mason_daemon::autoquarantine::title("unit", "a::b");
    let n = d
        .world()
        .unwrap()
        .tasks
        .values()
        .filter(|t| t.title == title)
        .count();
    assert_eq!(n, 1);
}

#[test]
fn a_suite_whose_rerun_could_not_tell_stays_red() {
    let failing = named(&[("unit", &["a::b"]), ("web", &["w::x", "w::y"])]);
    let failed = ["unit".to_string(), "web".to_string()].into();
    let still = still_red(&failing, &failed, &named(&[("unit", &["a::b"])]));
    assert_eq!(still, failing);
    let t = classify(&failing, &still, &no_ledger);
    assert_eq!(t.flaky_count(), 0);
    assert_eq!(t.real, failing);
}

#[test]
fn a_pass_alone_that_is_red_with_its_binary_makes_the_batch_red() {
    let failing = named(&[("unit", &["a::b"])]);
    let mut t = classify(&failing, &Named::new(), &no_ledger);
    assert!(!t.batch_red());
    t.unconfirmed();
    assert!(t.batch_red());
    assert_eq!(t.flaky_count(), 0);
    assert_eq!(t.real, failing);
}

#[test]
fn only_a_test_the_rerun_saw_pass_is_filed_as_flaky() {
    let failing = named(&[("unit", &["a::b", "c::d"]), ("web", &["w::x"])]);
    let t = classify(&failing, &Named::new(), &no_ledger);
    let seen = t.flaky_seen(&named(&[("unit", &["a::b", "z::z"])]));
    assert_eq!(seen, named(&[("unit", &["a::b"])]));
}
