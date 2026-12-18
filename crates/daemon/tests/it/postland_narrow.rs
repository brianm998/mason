// SPDX-License-Identifier: GPL-3.0-or-later

//! #3132 (throughput plan L3): the post-land run of a `verify = "after"` landing runs only what
//! the landed range's impact picks, plus the owed suites of open debts of tasks in the range
//! (which it pays), minus suites already proved whole on the tip's tree. Real git, real suites,
//! the real coordinator, as in `landing_verify_after.rs`; nothing is timed.

use crate::support;
use mason_core::*;
use mason_daemon::landing::post_land_selection;
use mason_daemon::suites::OWED_TO_FULL_TEST;
use mason_landing::git;
use support::lw::*;
use support::*;

fn toml(verify: &str) -> String {
    format!(
        "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"{verify}\"\n\
         [[tier]]\nname = \"batch\"\nsuites = [\"integration\", \"beta\"]\n\
         [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
    )
}

/// The impact map of the landing world: `a/**` picks `integration` as well, docs pick nothing.
fn tweak(d: String) -> String {
    d.replacen(
        "\"a/**\" = [\"alpha\"]",
        "\"a/**\" = [\"alpha\", \"integration\"]\n\"docs/**\" = []",
        1,
    )
}

fn world_for(verify: &str) -> W {
    world_built_tweaked(&toml(verify), "", &[], false, &tweak)
}

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn project(w: &W) -> mason_daemon::config::ProjectCfg {
    w.d.project(pid(w)).unwrap().clone()
}

/// The base tip once the landing has pushed it.
fn tip(w: &W) -> String {
    let p = project(w);
    let _ = git::run(&p.path, &["fetch", "-q", "origin"]);
    git::run(&p.path, &["rev-parse", &p.base_ref()])
        .unwrap()
        .trim()
        .to_string()
}

fn pick(w: &W, range: &[(u64, String)]) -> (Vec<String>, Vec<u64>) {
    let id = pid(w);
    let cfg = mason_daemon::landing::load_config(&w.d, id).unwrap();
    post_land_selection(&w.d, &project(w), id, &cfg, &w.d.current_def(id), range)
}

#[test]
fn a_docs_only_landing_runs_no_cargo_after_landing() {
    let w = world_for("before");
    // Control: a landing that touches `a/` picks the batch tier's `integration`.
    let a = w.task("code", &[("a/x.txt", "1")]);
    wait_for("it to land", 300, || w.landed(a));
    let code = tip(&w);
    let (picked, _) = pick(&w, &[(1, code)]);
    assert!(picked.contains(&"integration".to_string()), "{picked:?}");
    assert!(!picked.contains(&"beta".to_string()), "{picked:?}");
    // A docs-only landing picks no suite at all: the whole run is the nightly's.
    let t = w.task("docs", &[("docs/note.md", "text\n")]);
    wait_for("it to land", 300, || w.landed(t));
    let (picked, owed) = pick(&w, &[(2, tip(&w))]);
    assert!(picked.is_empty(), "{picked:?}");
    assert!(owed.is_empty());
}

#[test]
fn post_land_runs_the_owed_tests_of_debts_in_the_range() {
    let w = world_for("before");
    let p = project(&w);
    let mut debt = 0;
    let t = w.task_with("code", &[("a/x.txt", "1")], |w, t| {
        let head = git::run(&p.path, &["rev-parse", &p.branch(t.0)]).unwrap();
        debt = w
            .d
            .store
            .add_debt(
                t.0,
                "scratch",
                "suite:beta",
                &format!("{OWED_TO_FULL_TEST}beta"),
                "o",
                false,
                0,
            )
            .unwrap();
        w.d.store.set_debt_landed(debt, head.trim()).unwrap();
    });
    // Another task's debt, whose commit the range does not hold, is not paid by this run.
    let other = w
        .d
        .store
        .add_debt(9999, "scratch", "suite:alpha", "x", "o", false, 0)
        .unwrap();
    wait_for("it to land", 300, || w.landed(t));
    let (picked, owed) = pick(&w, &[(1, tip(&w))]);
    assert!(picked.contains(&"beta".to_string()), "{picked:?}");
    assert_eq!(owed, vec![debt], "{other}");
}

#[test]
fn a_green_post_land_run_pays_those_debts() {
    let w = world_for("after");
    let p = project(&w);
    let mut debt = 0;
    let t = w.task_with("code", &[("a/x.txt", "1")], |w, t| {
        let head = git::run(&p.path, &["rev-parse", &p.branch(t.0)]).unwrap();
        // Owed to the full test: no other payment is queued, only the post-land run pays it.
        debt = w
            .d
            .store
            .add_debt(
                t.0,
                "scratch",
                "suite:beta",
                &format!("{OWED_TO_FULL_TEST}beta"),
                "o",
                false,
                0,
            )
            .unwrap();
        w.d.store.set_debt_landed(debt, head.trim()).unwrap();
    });
    wait_for("it to land", 300, || w.landed(t));
    wait_for("the debt to be paid", 300, || {
        w.d.store.debt(debt).unwrap().unwrap().status == "paid"
    });
    assert!(w.d.landing().post_land_hold(pid(&w)).is_none());
}

#[test]
fn post_land_skips_tests_already_green_on_the_tip() {
    let w = world_for("before");
    let t = w.task("code", &[("a/x.txt", "1")]);
    wait_for("it to land", 300, || w.landed(t));
    let tip = tip(&w);
    let range = [(1, tip.clone())];
    assert!(pick(&w, &range).0.contains(&"integration".to_string()));
    // A whole green of `integration` on the tip's tree, recorded as a check's run is.
    let p = project(&w);
    let tree = git::run(&p.path, &["rev-parse", &format!("{tip}^{{tree}}")])
        .unwrap()
        .trim()
        .to_string();
    let def = w.d.current_def(pid(&w));
    assert!(mason_daemon::suites::record_check_evidence(
        &w.d.store,
        "scratch",
        &def,
        def.testing.suite("integration").unwrap(),
        1,
        &tree,
        "run-1",
        "node-1",
        true,
        "1..1\nok 1 - integration\n",
        &[],
        &[],
        true,
        std::path::Path::new("."),
    ));
    let picked = pick(&w, &range).0;
    assert!(!picked.contains(&"integration".to_string()), "{picked:?}");
}
