// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 2806 (amending 1667): the tests a tier budget defers are owed as one `tests:list`
//! debt per task, a green full test of a commit that holds the task pays it, a red one does not,
//! and a C0 change is never budgeted. No test here waits for time to pass; the clock is a
//! number. No binary is copied.

use crate::support::*;
use mason_daemon::impact_brake::{self, effective, list_scope, owe_deferred, settled_by};
use mason_store::FullTestRow;
use mason_testing::{ImpactBrake, ParserKind, Suite};
use serde_json::json;
use std::time::Duration;

const TIERS: &str = "[[rule]]\ntier = \"C0\"\npaths = [\"core/**\"]\nreason = \"x\"\n\
                     [[rule]]\ntier = \"C3\"\npaths = [\"leaf/**\"]\nreason = \"x\"\n";

fn suite() -> Suite {
    let mut s = Suite::new("cargo-workspace", "cargo test", ParserKind::Nextest);
    s.impact_budget_tiers = [("c2", 300u64), ("c3", 120)]
        .into_iter()
        .map(|(k, v)| (k.to_string(), Duration::from_secs(v)))
        .collect();
    s.impact_brake = Some(ImpactBrake {
        debts: Some(60),
        ..Default::default()
    });
    s
}

fn paths(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn tree() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.path().join(".mason")).unwrap();
    std::fs::write(t.path().join(".mason/tiers.toml"), TIERS).unwrap();
    t
}

fn full_test(d: &mason_daemon::Daemon, commit: &str, verdict: &str, at: u64) {
    let id = d
        .store
        .add_full_test(&FullTestRow {
            project: "scratch".into(),
            schedule: "nightly".into(),
            commit: commit.into(),
            trigger: "nightly".into(),
            started_ms: at,
            ..Default::default()
        })
        .unwrap();
    d.store.finish_full_test(id, at + 1, verdict, "").unwrap();
}

fn rows(d: &mason_daemon::Daemon) -> Vec<(String, String)> {
    d.store
        .full_tests("scratch", "nightly")
        .unwrap()
        .into_iter()
        .map(|r| (r.commit, r.verdict))
        .collect()
}

#[test]
fn a_c3_change_over_budget_owes_one_tests_list_debt_with_the_deferred_names() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start_with(|_| {});
    let t = tree();
    let eff = effective(
        &d,
        "scratch",
        None,
        &suite(),
        t.path(),
        &paths(&["leaf/a.rs"]),
        0,
    );
    assert_eq!(eff.limit, Some(Duration::from_secs(120)));
    assert!(eff.owed && eff.braked.is_none());

    let names = vec!["it::a".to_string(), "it::b".to_string()];
    let one = owe_deferred(&d, "scratch", 7, &names, eff.tier, 5).unwrap();
    // The same deferral again is the same debt.
    assert_eq!(
        owe_deferred(&d, "scratch", 7, &names, eff.tier, 6),
        Some(one)
    );
    let open = d.store.debts(Some(7), true).unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].scope, list_scope(&names));
    assert!(open[0].scope.starts_with(impact_brake::LIST_SCOPE));
    assert_eq!(impact_brake::names_of(&d, 7), names);
    assert!(impact_brake::deferred_note(2, Some(one), eff.tier).contains("deferred as debt"));
    assert!(owe_deferred(&d, "scratch", 8, &[], None, 5).is_none());
}

#[test]
fn a_whole_run_green_settles_it_and_a_red_one_does_not() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start_with(|_| {});
    full_test(&d, "red1111111", "red", 10);
    full_test(&d, "cut2222222", "cut off", 20);
    // `a` is an ancestor of `b` when it is the commit the task landed and `b` is a later one.
    let anc = |a: &str, b: &str| a == "landed" && b.starts_with("green");
    assert_eq!(settled_by(&rows(&d), "landed", &anc), None);
    full_test(&d, "green33333", "green", 30);
    let proof = settled_by(&rows(&d), "landed", &anc).unwrap();
    assert!(proof.contains("green33333"), "{proof}");
    // A green of a commit that does not hold the task's commit proves nothing.
    assert_eq!(settled_by(&rows(&d), "other", &anc), None);
}

/// With `macos = "false"` on the full CI schedule its green ran no Mac test: the debt waits for
/// the `suites` schedule that runs them on this Mac.
#[test]
fn a_full_ci_green_without_macos_needs_the_mac_suites_too() {
    let anc = |a: &str, b: &str| a == "landed" && b.starts_with("green");
    for (inputs, mac, proved) in [
        ("", false, true),
        ("inputs = { macos = \"false\" }\n", false, false),
        ("inputs = { macos = \"false\" }\n", true, true),
    ] {
        let s = Scratch::new("true", json!({"steps": {}}));
        let mut schedules = format!(
            "[schedule.nightly]\nkind = \"ci\"\nworkflow = \"ci.yml\"\nat = \"01:00\"\n{inputs}"
        );
        schedules.push_str("[schedule.nightly-mac]\nkind = \"suites\"\nat = \"02:00\"\n");
        s.write_project("scratch", "true", &schedules);
        let d = s.start_with(|_| {});
        full_test(&d, "green33333", "green", 10);
        if mac {
            let id = d
                .store
                .add_full_test(&FullTestRow {
                    project: "scratch".into(),
                    schedule: "nightly-mac".into(),
                    commit: "green44444".into(),
                    trigger: "nightly".into(),
                    started_ms: 20,
                    ..Default::default()
                })
                .unwrap();
            d.store.finish_full_test(id, 21, "green", "").unwrap();
        }
        let pid = d.project_id_by_name("scratch").unwrap();
        let p = d.project(pid).unwrap().clone();
        let proof = impact_brake::full_proof(&d, &p, "landed", &anc);
        assert_eq!(proof.is_some(), proved, "{inputs:?} {mac}: {proof:?}");
    }
}

#[test]
fn a_c0_change_defers_nothing_and_a_brake_on_open_debts_runs_every_pick() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start_with(|_| {});
    let t = tree();
    let eff = effective(
        &d,
        "scratch",
        None,
        &suite(),
        t.path(),
        &paths(&["core/x.rs", "leaf/a.rs"]),
        0,
    );
    assert!(eff.limit.is_none() && !eff.owed);
    // No manifest: nothing can be placed, so nothing is budgeted.
    let bare = tempfile::tempdir().unwrap();
    let eff = effective(
        &d,
        "scratch",
        None,
        &suite(),
        bare.path(),
        &paths(&["leaf/a.rs"]),
        0,
    );
    assert!(eff.limit.is_none());
    // 61 open debts is over the ceiling of 60: the budget is off and the note says why.
    for i in 0..61 {
        d.store
            .add_debt(i, "scratch", "tests:all", "x", "brian", false, 0)
            .unwrap();
    }
    let eff = effective(
        &d,
        "scratch",
        None,
        &suite(),
        t.path(),
        &paths(&["leaf/a.rs"]),
        0,
    );
    assert!(eff.limit.is_none());
    assert!(eff.braked.unwrap().contains("61 open debts"));
}
