// SPDX-License-Identifier: GPL-3.0-or-later

//! #3140 (throughput plan D3): a debt is settled when every test it owes is green in the green
//! store on any tree that holds the task's landed commit, and the open backlog is triaged: debts
//! whose owed tests are gone from the base close as moot, the rest are grouped by owed list.
//! Greens are written straight to the store; nothing here waits for time to pass.

use crate::support;
use mason_daemon::suites::{self, family_hash, GREEN_KIND};
use mason_daemon::Daemon;
use mason_landing::git;
use serde_json::json;
use std::sync::Arc;
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["checks"]
uses = { compile = 1 }
on_red = "develop"
max_rounds = 4
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;

const OWED: &str = "test:owed_one::it_is_owed";

/// Three commits on the base: setup, the task's commit (adds the owed test), a later commit.
/// Returns the daemon and their trees `(before, landed, later)` and the landed commit.
fn world() -> (Scratch, Arc<Daemon>, [String; 3], String) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            ("checks.sh", "echo 1..1\necho 'ok 1 - a'\n"),
        ],
        "setup",
    );
    s.push_files(
        &[("tests/owed_one.rs", "#[test]\nfn it_is_owed() {}\n")],
        "task",
    );
    s.push_files(&[("later.txt", "later\n")], "later");
    let d = s.start_with(|c| c.debt_interval = std::time::Duration::ZERO);
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let p = d.project(d.project_id_by_name("scratch").unwrap()).unwrap();
    let rev = |r: &str| {
        git::run(&p.path, &["rev-parse", r])
            .unwrap()
            .trim()
            .to_string()
    };
    let base = p.base_ref();
    let trees = [
        rev(&format!("{base}~2^{{tree}}")),
        rev(&format!("{base}~1^{{tree}}")),
        rev(&format!("{base}^{{tree}}")),
    ];
    let landed = rev(&format!("{base}~1"));
    (s, d, trees, landed)
}

fn debt(d: &Arc<Daemon>, task: u64, owed: &str, landed: &str) -> u64 {
    let id = d
        .store
        .add_debt(task, "scratch", "step:test", "skipped", "brian", false, 0)
        .unwrap();
    d.store.set_debt_owed(id, owed, landed).unwrap();
    d.store.set_debt_landed(id, landed).unwrap();
    id
}

fn green(d: &Arc<Daemon>, tree: &str, names: &[&str]) {
    let pid = d.project_id_by_name("scratch").unwrap();
    let def = d.current_def(pid);
    let h = family_hash(&def, def.testing.suite("checks").unwrap());
    let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
    d.store
        .put_test_greens(
            "scratch",
            &h,
            tree,
            GREEN_KIND,
            &names,
            0,
            mason_daemon::daemon::now_ms(),
        )
        .unwrap();
}

fn row(d: &Arc<Daemon>, id: u64) -> mason_store::DebtRow {
    d.store
        .debts(None, false)
        .unwrap()
        .into_iter()
        .find(|r| r.id == id)
        .unwrap()
}

#[test]
fn a_debt_is_settled_by_owed_tests_green_on_a_later_tree() {
    let (_s, d, trees, landed) = world();
    let id = debt(&d, 7, OWED, &landed);
    assert_eq!(suites::settle_debts(&d), 0);
    // Another run's green on a later tree, named from its crate root, pays it.
    green(&d, &trees[2], &["tests::owed_one::it_is_owed"]);
    assert_eq!(suites::settle_debts(&d), 1);
    let r = row(&d, id);
    assert_eq!(r.status, "paid");
    assert!(r.how.contains("owed test"), "{}", r.how);
}

#[test]
fn a_green_on_a_tree_without_the_task_does_not_settle_it() {
    let (_s, d, trees, landed) = world();
    let id = debt(&d, 7, OWED, &landed);
    // Green before the task landed: that tree does not hold its commit.
    green(&d, &trees[0], &["owed_one::it_is_owed"]);
    assert_eq!(suites::settle_debts(&d), 0);
    assert_eq!(row(&d, id).status, "open");
    // A later tree green for only one of two owed tests settles nothing either.
    let two = format!("{OWED}\ntest:owed_one::it_is_second");
    let id2 = debt(&d, 8, &two, &landed);
    green(&d, &trees[2], &["owed_one::it_is_owed"]);
    suites::settle_debts(&d);
    assert_eq!(row(&d, id2).status, "open");
    assert_eq!(row(&d, id).status, "paid");
}

#[test]
fn the_backlog_triage_marks_debts_whose_tests_are_gone_moot() {
    let (_s, d, _trees, landed) = world();
    let gone = debt(&d, 7, "test:owed_one::it_was_deleted_long_ago", &landed);
    let kept = debt(&d, 8, OWED, &landed);
    let old = d
        .store
        .add_debt(9, "scratch", "suite:checks", "old", "brian", false, 0)
        .unwrap();
    let t = suites::triage_backlog(&d);
    // The daemon's own startup triage may have closed `gone` first, leaving this call nothing
    // to moot; the row below is closed as moot whichever pass did it.
    assert!(t.moot.iter().all(|m| *m == gone), "{:?}", t.moot);
    let r = row(&d, gone);
    assert_eq!(r.status, "paid");
    assert!(r.how.starts_with("moot:"), "{}", r.how);
    // The rest is reported grouped by what it owes (an older debt by its scope).
    assert_eq!(row(&d, kept).status, "open");
    assert!(
        t.open.contains(&(OWED.to_string(), vec![kept])),
        "{:?}",
        t.open
    );
    assert!(
        t.open.contains(&("suite:checks".to_string(), vec![old])),
        "{:?}",
        t.open
    );
}
