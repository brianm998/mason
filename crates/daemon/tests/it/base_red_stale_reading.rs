// SPDX-License-Identifier: GPL-3.0-or-later

use crate::support::{lw::*, sh, wait_for};
use mason_daemon::{landing::BaseReading, suites::OverRun};

const SUITE: &str = "exit-scripts-landing";
const SCRIPT: &str = "scripts/exit/s07.sh";
const FAILURE: &str = "s07 (over 900 s)";

fn project() -> W {
    let definition = r#"schema = 1
start = "develop"
[step.develop]
type = "agent"
category = "developing"
next = "land"
[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3
[impact]
"a/**" = ["exit-scripts-landing"]
[suite.exit-scripts-landing]
command = "sh checks.sh s07"
parser = "tap"
min_tests = 1
level = "unit"
"#;
    world(
        "window = \"1s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"exit-scripts-landing\"]\n",
        &[(".mason/mason.toml", definition), (SCRIPT, "exit 1\n")],
    )
}

fn tip(w: &W) -> String {
    crate::support::tip_of(&w.s.repo, "origin/main")
}

fn record(w: &W, tested: &str) -> String {
    let mut vr = OverRun::default();
    vr.failed.insert(SUITE.into());
    vr.failing.insert(SUITE.into(), vec![FAILURE.into()]);
    BaseReading {
        tested,
        why: FAILURE,
        vr: &vr,
        batch_id: 2070,
        log_dir: w.s.root.path(),
        members: &[],
    }
    .record(&w.d, w.d.project_id_by_name("scratch").unwrap())
}

#[test]
fn a_reading_on_an_older_base_does_not_freeze_the_tip() {
    let w = project();
    let old = tip(&w);
    let dir = w.s.root.path().join("fixed");
    add_worktree(&w.s.repo, "fixed", &dir);
    std::fs::write(dir.join(SCRIPT), "exit 0\n").unwrap();
    sh(&dir, &["commit", "-qam", "fix s07"]);
    retry_git(
        &dir,
        &["update-ref", "refs/remotes/origin/main", "HEAD", &old],
    );
    let new = tip(&w);
    assert_ne!(old, new);
    let note = record(&w, &old);
    assert!(
        note.contains(&old) && note.contains(&new) && note.contains("unverified"),
        "{note}"
    );
    assert!(w.d.store.freezes().unwrap().is_empty());
    assert!(w.d.store.partial_baseline(&new, SUITE).unwrap().is_none());
    assert!(w.d.world().unwrap().tasks.is_empty());
}

#[test]
fn a_reading_at_the_tip_still_freezes_and_names_that_commit() {
    let w = project();
    let tested = tip(&w);
    record(&w, &tested);
    let freezes = w.d.store.freezes().unwrap();
    assert_eq!(freezes.len(), 1);
    let freeze = &freezes[0];
    assert_eq!(freeze.source, "base-red");
    assert!(freeze.reason.contains(&format!("[base-red {tested} ")));
    let fix = mason_core::TaskId(freeze.fix_task.unwrap());
    assert!(w.d.world().unwrap().tasks[&fix].body.contains(&tested));
    assert_eq!(
        w.d.store
            .partial_baseline(&tested, SUITE)
            .unwrap()
            .unwrap()
            .0,
        [FAILURE]
    );
}

#[test]
fn an_exit_scripts_freeze_does_not_hold_tasks_on_not_run_entries() {
    let w = project();
    let skipped = ["s08 (not run: out of time)".into()];
    w.d.store
        .put_baseline(&tip(&w), SUITE, &skipped, &skipped, 0, 1)
        .unwrap();
    w.d.store
        .set_base_red_freeze("scratch", FAILURE, Some(999_999), 2)
        .unwrap();
    let task = w.task("reaches exit scripts", &[("a/change", "1")]);
    wait_for("task to land under the freeze", 240, || w.landed(task));
    assert_eq!(w.d.store.freezes().unwrap().len(), 1);
}
