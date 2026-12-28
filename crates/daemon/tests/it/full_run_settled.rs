// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3818: a red full run is retested only where it failed, and the card stops being red once
//! every failure has passed on a commit that holds its fix. The CI host is a fake and the passes
//! are the records a test run writes, or a real known-red rerun's. No timing is asserted: the
//! watch is given its clock.

use crate::support;
use mason_adapter_api::service::{CommitRun, JobFailure};
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::ci_watch::Rules;
use mason_core::{EventKind, Priority, TaskId, TrustSource};
use mason_daemon::ci_watch::{pass, Source};
use mason_daemon::releases::ci_read::{judge_runs, Which};
use mason_daemon::views::Ctx;
use mason_protocol::{CiStatus, ViewKind};
use mason_store::FullTestRow;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::Mutex;
use support::lw::*;
use support::*;

const CFG: &str =
    "window = \"1s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
const URL: &str = "https://github.com/o/r/actions/runs/";
const TWO_TESTS: &str = r#"[{"workflow":"CI","job":"test (1)","group":"test",
    "signatures":["a::b","a::c","-p x --test it"]}]"#;
const TESTS_AND_LINT: &str = r#"[{"workflow":"CI","job":"test (1)","group":"test",
    "signatures":["a::b","a::c"]},
    {"workflow":"CI","job":"lint","group":"lint","signatures":["shard red: x"]}]"#;
const LINT: &str =
    r#"[{"workflow":"CI","job":"lint","group":"lint","signatures":["shard red: x"]}]"#;

#[derive(Default)]
struct Host {
    runs: Mutex<Vec<ActionsRun>>,
    jobs: Mutex<BTreeMap<u64, Vec<ActionsJob>>>,
}

impl Source for Host {
    fn runs(&self, _branch: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(self.runs.lock().unwrap().clone())
    }
    fn jobs(&self, run: u64) -> Result<Vec<ActionsJob>, String> {
        Ok(self
            .jobs
            .lock()
            .unwrap()
            .get(&run)
            .cloned()
            .unwrap_or_default())
    }
    fn log_tail(&self, _job: u64) -> Option<String> {
        None
    }
    fn commit_runs(&self, sha: &str) -> Result<Vec<CommitRun>, String> {
        Ok(self
            .runs
            .lock()
            .unwrap()
            .iter()
            .filter(|a| a.sha == sha && a.event == "push")
            .map(|a| CommitRun {
                workflow: a.workflow.clone(),
                path: String::new(),
                event: a.event.clone(),
                status: "completed".into(),
                conclusion: a.conclusion.clone(),
                url: a.url.clone(),
                id: a.id.to_string(),
                attempt: 1,
            })
            .collect())
    }
    fn red_jobs(&self, _run: &str, _wf: &str) -> Vec<JobFailure> {
        vec![]
    }
}

/// A world, the commit its full run was red on, and the watch's clock.
struct T {
    w: W,
    host: Host,
    red: String,
    clock: Cell<u64>,
}

fn job(id: u64, name: &str, conclusion: &str) -> ActionsJob {
    ActionsJob {
        id,
        name: name.into(),
        conclusion: Some(conclusion.into()),
        status: "completed".into(),
    }
}

fn arun(id: u64, sha: &str, at: u64, conclusion: &str, event: &str) -> ActionsRun {
    ActionsRun {
        id,
        workflow: "CI".into(),
        sha: sha.into(),
        url: format!("{URL}{id}"),
        created_ms: at,
        conclusion: Some(conclusion.into()),
        event: event.into(),
    }
}

fn head(w: &W) -> (String, String) {
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    let rev = |r: &str| sh(&w.s.repo, &["rev-parse", r]).trim().to_string();
    (rev("origin/main"), rev("origin/main^{tree}"))
}

/// A world with a finished red full run of its tip, whose record holds `red`.
fn world_red(red: &str) -> T {
    world_red_files(red, &[])
}

fn world_red_files(red: &str, files: &[(&str, &str)]) -> T {
    let w = world_with(
        CFG,
        &|_| {
            "[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"true\"\ncancel = \"true\"\npoll_s = 100000\ntimeout_s = 120\n".to_string()
        },
        files,
    );
    let (sha, _) = head(&w);
    let id =
        w.d.store
            .add_full_test(&FullTestRow {
                project: "scratch".into(),
                schedule: "full".into(),
                commit: sha.clone(),
                trigger: "nightly".into(),
                started_ms: 1,
                ..Default::default()
            })
            .unwrap();
    w.d.store
        .finish_full_test(id, 2, "red", &format!("{URL}1"))
        .unwrap();
    w.d.store.set_full_test_red(id, red).unwrap();
    let host = Host::default();
    host.runs
        .lock()
        .unwrap()
        .push(arun(1, &sha, 1000, "failure", "workflow_dispatch"));
    T {
        w,
        host,
        red: sha,
        clock: Cell::new(mason_daemon::daemon::now_ms()),
    }
}

impl T {
    /// A new develop commit with a green push run; returns `(commit, tree)`.
    fn land(&self, file: &str) -> (String, String) {
        self.w.s.push_files(&[(file, "1")], file);
        let at = head(&self.w);
        self.push_run(&at.0);
        at
    }

    fn push_run(&self, sha: &str) -> u64 {
        let mut runs = self.host.runs.lock().unwrap();
        let id = runs.len() as u64 + 1;
        runs.push(arun(id, sha, 1000 + id * 1000, "success", "push"));
        id
    }

    fn passes(&self, tree: &str, names: &[&str]) {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        self.w
            .d
            .store
            .put_test_greens("scratch", "h", tree, "github", &names, 0, self.clock.get())
            .unwrap();
    }

    /// One look of the watch, minutes after the last, and the card it leaves.
    fn card(&self) -> CiStatus {
        self.clock.set(self.clock.get() + 120_000);
        let w = &self.w;
        let pid = w.d.project_id_by_name("scratch").unwrap();
        let rules = Rules {
            workflows: vec![],
            exclude: vec![],
            gate: None,
            agreement: 2,
            red_ticket_after_ms: u64::MAX / 2,
            max_open_auto: 0,
            freeze_on_gate: false,
            auto_approve: false,
            auto_approve_max: 0,
            auto_revert: false,
            dry_run: true,
            max_reverts_per_day: 0,
        };
        pass(&w.d, pid, &rules, &self.host, self.clock.get()).unwrap();
        let world = w.d.world().unwrap();
        match Ctx::new(&w.d, &world)
            .view(ViewKind::Projects, "", 0, "", 0, 0)
            .and_then(|v| v.body)
        {
            Some(mason_protocol::view::Body::Projects(p)) => {
                p.cards.into_iter().next().unwrap().ci.expect("a ci field")
            }
            other => panic!("no projects view: {other:?}"),
        }
    }

    fn short(sha: &str) -> &str {
        &sha[..7]
    }
}

#[test]
fn the_card_counts_the_failures_that_are_left() {
    let t = world_red(TWO_TESTS);
    let (_, tree) = t.land("one.txt");
    let c = t.card();
    let line = format!("Full run on {}: 2 of 2 failures left", T::short(&t.red));
    assert_eq!((c.state.as_str(), c.line.as_str()), ("red", line.as_str()));
    t.passes(&tree, &["a::b"]);
    let c = t.card();
    let line = format!("Full run on {}: 1 of 2 failures left", T::short(&t.red));
    assert_eq!((c.state.as_str(), c.line.as_str()), ("red", line.as_str()));
    assert_eq!(
        (c.full_state.as_str(), c.url.as_str()),
        ("red", c.full_url.as_str())
    );
    assert_eq!(c.full_line, "");
}

#[test]
fn the_card_is_not_red_when_every_failure_passed_later() {
    let t = world_red(TWO_TESTS);
    let (tip, tree) = t.land("one.txt");
    t.passes(&tree, &["a::b", "a::c"]);
    let c = t.card();
    assert_eq!(
        (c.state.as_str(), c.full_state.as_str()),
        ("green", "settled")
    );
    assert_eq!(c.sha, tip);
    assert_eq!(
        c.full_line,
        format!(
            "Full run on {} was red; all 2 failures now pass on {}",
            T::short(&t.red),
            T::short(&tip)
        )
    );
    // It stays so when the record of passes is gone.
    assert_eq!(t.card().full_state, "settled");
}

#[test]
fn an_unchanged_store_is_not_asked_for_greens_again() {
    let t = world_red(TWO_TESTS);
    let (_, tree) = t.land("one.txt");
    let reads = || t.w.d.store.green_rows_reads();
    let left = |n: u32| {
        let c = t.card();
        let line = format!("Full run on {}: {n} of 2 failures left", T::short(&t.red));
        assert_eq!(c.line, line);
    };
    left(2);
    let first = reads();
    left(2);
    assert_eq!(reads(), first, "nothing changed");
    t.passes(&tree, &["a::b"]);
    left(1);
    assert_eq!(reads(), first + 1, "a new green of the same tree");
    // One name fewer is asked for once, then not again.
    left(1);
    left(1);
    assert_eq!(reads(), first + 2);
    // A green on a later commit is still seen.
    let (tip, tree) = t.land("two.txt");
    t.passes(&tree, &["a::c"]);
    let c = t.card();
    assert_eq!(c.full_state, "settled", "{}", c.line);
    assert_eq!(c.sha, tip);
    assert_eq!(reads(), first + 3);
}

#[test]
fn a_pass_on_a_commit_without_the_fix_settles_nothing() {
    let t =
        world_red(r#"[{"workflow":"CI","job":"test (1)","group":"test","signatures":["a::b"]}]"#);
    let (before_sha, before) = t.land("one.txt");
    t.passes(&before, &["a::b"]);
    // The fix is filed from the run, and lands after that commit.
    let fix = t.w.task_with("a::b fails", &[("x/fix.txt", "1")], |w, id| {
        w.d.emit(EventKind::TrackerEdited {
            task: id,
            title: "a::b fails".into(),
            body: format!("Run: {URL}1\nCommit: {}\n\n- `a::b`\n", t.red),
            priority: Priority::Normal,
        })
        .unwrap();
    });
    wait_for("the fix to land", 240, || t.w.landed(fix));
    let (tip, tree) = head(&t.w);
    assert_ne!(tip, before_sha);
    t.push_run(&tip);
    let c = t.card();
    assert_eq!(c.state, "red", "{}", c.line);
    assert!(c.line.ends_with("1 of 1 failures left"), "{}", c.line);
    // No result on a commit with the fix: the test is given to the known-red rerun.
    let held: Vec<Option<TaskId>> =
        t.w.d
            .store
            .ledger()
            .unwrap()
            .iter()
            .filter(|r| r.test == "a::b")
            .map(|r| r.fix_task.map(TaskId))
            .collect();
    assert_eq!(held, [Some(fix)]);
    t.passes(&tree, &["a::b"]);
    let c = t.card();
    assert_eq!(c.full_state, "settled", "{}", c.line);
}

#[test]
fn a_test_that_was_not_executed_settles_nothing() {
    let t = world_red(TWO_TESTS);
    let (tip, tree) = t.land("one.txt");
    // Another test ran, and the suite was recorded green: neither ran the failed ones.
    t.passes(&tree, &["a::z"]);
    t.w.d
        .store
        .put_suite_green("scratch", "alpha", &tip, 1, t.clock.get())
        .unwrap();
    // A pass that a later red of the same tree took back.
    t.passes(&tree, &["a::c"]);
    t.w.d
        .store
        .put_test_reds("scratch", "h", &tree, &["a::c".into()], t.clock.get() + 1)
        .unwrap();
    let c = t.card();
    assert_eq!(c.state, "red");
    assert!(c.line.ends_with("2 of 2 failures left"), "{}", c.line);
}

#[test]
fn a_job_that_names_no_test_is_settled_by_its_own_later_green() {
    let t = world_red(LINT);
    let (one, _) = t.land("one.txt");
    let other = t.push_run(&one);
    t.host.jobs.lock().unwrap().insert(
        other,
        vec![job(20, "test (1)", "success"), job(21, "lint", "failure")],
    );
    let c = t.card();
    assert!(c.line.ends_with("1 of 1 failures left"), "{}", c.line);
    let (two, _) = t.land("two.txt");
    let green = t.push_run(&two);
    t.host
        .jobs
        .lock()
        .unwrap()
        .insert(green, vec![job(30, "lint", "success")]);
    let c = t.card();
    assert_eq!(
        (c.state.as_str(), c.full_state.as_str()),
        ("green", "settled")
    );
}

#[test]
fn jobs_that_were_cut_off_are_named_as_not_tested() {
    let t = world_red(TESTS_AND_LINT);
    t.host.jobs.lock().unwrap().insert(
        1,
        vec![
            job(1, "test (1)", "failure"),
            job(2, "lint", "failure"),
            job(3, "macos", "cancelled"),
            job(4, "windows", "timed_out"),
            job(5, "release", "skipped"),
        ],
    );
    let (tip, tree) = t.land("one.txt");
    t.passes(&tree, &["a::b", "a::c"]);
    let green = t.push_run(&tip);
    t.host
        .jobs
        .lock()
        .unwrap()
        .insert(green, vec![job(30, "lint", "success")]);
    let c = t.card();
    assert_eq!(
        c.full_line,
        format!(
            "Full run on {} was red; all 3 failures now pass on {}; 2 jobs were not tested",
            T::short(&t.red),
            T::short(&tip)
        )
    );
}

#[test]
fn the_release_check_and_the_update_channel_do_not_count_a_settled_run_as_green() {
    let t = world_red(TWO_TESTS);
    let (_, tree) = t.land("one.txt");
    t.passes(&tree, &["a::b", "a::c"]);
    assert_eq!(t.card().full_state, "settled");
    let rows = t.w.d.store.full_tests("scratch", "full").unwrap();
    assert_eq!(rows[0].verdict, "red");
    assert!(t
        .w
        .d
        .store
        .suite_green_bases("scratch", "cargo-workspace")
        .unwrap()
        .is_empty());
    assert!(mason_daemon::update::resolve_green(&t.w.d, &t.w.s.origin, "main", false).is_err());
    let run = CommitRun {
        workflow: "CI".into(),
        path: String::new(),
        event: "workflow_dispatch".into(),
        status: "completed".into(),
        conclusion: Some("failure".into()),
        url: format!("{URL}1"),
        id: "1".into(),
        attempt: 1,
    };
    let read = judge_runs(&[run], &Which::default());
    // The release check does not count a dispatch run at all, so it has no green from this one.
    assert_ne!(read.ci, mason_releases::release_run::Ci::Green);
}

/// `alpha` for the reruns: `a::b` passes unless the tree holds `red.ab`; each run adds a line to
/// the file `runs.path` names.
const NAMED: &str = r#"#!/bin/sh
[ -f runs.path ] && echo run >> "$(cat runs.path)"
echo "1..1"
if [ -f red.ab ]; then echo "not ok 1 - a::b"; exit 1; fi
echo "ok 1 - a::b"
"#;
const ONE_TEST: &str =
    r#"[{"workflow":"CI","job":"test (1)","group":"test","signatures":["a::b"]}]"#;

#[test]
fn a_failure_with_no_fix_task_is_rerun_once_and_settles_the_run() {
    let t = world_red_files(ONE_TEST, &[("checks.sh", NAMED)]);
    // No later commit: nothing to rerun on.
    assert_eq!(t.card().state, "red");
    let runs = t.w.s.root.path().join("runs");
    t.w.s
        .push_files(&[("runs.path", runs.to_str().unwrap())], "count the runs");
    let (tip, _) = head(&t.w);
    t.push_run(&tip);
    wait_for("the rerun to settle the run", 240, || {
        t.card().full_state == "settled"
    });
    assert_eq!(std::fs::read_to_string(&runs).unwrap(), "run\n");
    assert!(t.w.d.store.ledger().unwrap().is_empty());
}

#[test]
fn a_failure_with_no_fix_task_that_fails_again_stays_red_with_a_fix_filed() {
    let t = world_red_files(ONE_TEST, &[("checks.sh", NAMED)]);
    t.land("red.ab");
    let entry = || {
        t.w.d
            .store
            .ledger()
            .unwrap()
            .into_iter()
            .find(|r| r.test == "a::b")
    };
    wait_for("the rerun's red to get a fix", 240, || {
        let c = t.card();
        assert_eq!(c.state, "red", "{}", c.line);
        entry().is_some_and(|r| r.fix_task.is_some())
    });
    let row = entry().unwrap();
    assert_eq!((row.suite.as_str(), row.source.as_str()), ("alpha", "base"));
    let fix = TaskId(row.fix_task.unwrap());
    assert!(t.w.d.world().unwrap().tasks.contains_key(&fix));
    let c = t.card();
    assert!(c.line.ends_with("1 of 1 failures left"), "{}", c.line);
}

/// A cargo test that failed in the job of the exit scripts, as one a failed script ran does.
const IN_EXIT_JOB: &str = r#"[{"workflow":"CI","job":"exit-scripts (ubuntu-latest, 4)",
    "group":"exit-scripts","signatures":["a::b"]}]"#;
const CARGO: &str =
    "#!/bin/sh\necho cargo >> \"$(cat runs.path)\"\necho \"1..1\"\necho \"ok 1 - a::b\"\n";
const EXIT_RUNNER: &str =
    "#!/bin/sh\necho exit >> \"$(cat runs.path)\"\necho \"1..1\"\necho \"ok 1 - s1\"\n";

#[test]
fn a_cargo_test_that_failed_in_an_exit_script_job_is_rerun_by_the_cargo_suite() {
    let definition = format!(
        "{}\n[suite.cargo-workspace]\ncommand = \"sh cargo.sh\"\nparser = \"tap\"\nmin_tests = 1\n\
         level = \"unit\"\n\n[suite.exit-scripts]\nci_jobs = [\"exit-scripts (ubuntu-latest, *)\"]\n\
         command = \"sh run-changed-exit-scripts.sh\"\nparser = \"tap\"\nmin_tests = 1\nlevel = \"unit\"\n",
        def()
    );
    let dir = tempfile::tempdir().unwrap();
    let runs = dir.path().join("runs");
    let t = world_red_files(
        IN_EXIT_JOB,
        &[
            (".mason/mason.toml", &definition),
            ("cargo.sh", CARGO),
            ("run-changed-exit-scripts.sh", EXIT_RUNNER),
            ("runs.path", runs.to_str().unwrap()),
        ],
    );
    t.land("one.txt");
    wait_for("the rerun to settle the run", 240, || {
        let c = t.card();
        let ran = std::fs::read_to_string(&runs).unwrap_or_default();
        assert!(!ran.contains("exit"), "the exit runner ran: {ran:?}");
        c.full_state == "settled"
    });
    assert_eq!(std::fs::read_to_string(&runs).unwrap(), "cargo\n");
}

/// `alpha` for a rerun that is green and names `a::b` only where the tree holds `name.ab`; each
/// run adds a line to the file `runs.path` names.
const NAMES_LATER: &str = r#"#!/bin/sh
echo run >> "$(cat runs.path)"
echo "1..1"
if [ -f name.ab ]; then echo "ok 1 - a::b"; else echo "ok 1 - a::z"; fi
"#;

#[test]
fn a_green_rerun_that_does_not_name_the_test_is_made_again() {
    let dir = tempfile::tempdir().unwrap();
    let runs = dir.path().join("runs");
    let t = world_red_files(
        ONE_TEST,
        &[
            ("checks.sh", NAMES_LATER),
            ("runs.path", runs.to_str().unwrap()),
        ],
    );
    t.land("one.txt");
    assert_eq!(t.card().state, "red");
    let ran = || std::fs::read_to_string(&runs).unwrap_or_default();
    wait_for("the first rerun", 240, || !ran().is_empty());
    t.land("name.ab");
    // Each look is minutes after the last, so the try after an unanswered one comes due.
    wait_for("a second rerun to settle the run", 240, || {
        if t.card().full_state == "settled" {
            return true;
        }
        let text = t.w.d.store.ci_watch_state("scratch").unwrap().unwrap();
        let state: serde_json::Value = serde_json::from_str(&text).unwrap();
        let asked = &state["settled"]["asked"];
        assert_eq!(
            *asked,
            serde_json::json!([]),
            "answered by a run without it"
        );
        false
    });
    assert_eq!(ran(), "run\nrun\n");
}

/// File the fix of `a::b` from the full run and wait for it to land.
fn land_fix(t: &T) -> TaskId {
    let fix = t.w.task_with("a::b fails", &[("x/fix.txt", "1")], |w, id| {
        w.d.emit(EventKind::TrackerEdited {
            task: id,
            title: "a::b fails".into(),
            body: format!("Run: {URL}1\nCommit: {}\n\n- `a::b`\n", t.red),
            priority: Priority::Normal,
        })
        .unwrap();
    });
    wait_for("the fix to land", 240, || t.w.landed(fix));
    let (tip, _) = head(&t.w);
    t.push_run(&tip);
    fix
}

/// The known-red entry of `a::b`.
fn entry(t: &T) -> Option<mason_store::LedgerRow> {
    let rows = t.w.d.store.ledger().unwrap();
    rows.into_iter().find(|r| r.test == "a::b")
}

fn no_greens(t: &T) -> bool {
    let names = ["a::b".to_string()];
    head(&t.w);
    let trees: Vec<String> = sh(&t.w.s.repo, &["log", "--all", "--format=%T"])
        .lines()
        .map(String::from)
        .collect();
    let store = &t.w.d.store;
    store
        .green_rows_of("scratch", &names, &trees)
        .unwrap()
        .is_empty()
}

#[test]
fn a_landed_fix_whose_rerun_on_this_mac_passes_clears_the_card() {
    let t = world_red_files(ONE_TEST, &[("checks.sh", NAMED)]);
    land_fix(&t);
    // The first look enters the test for the rerun.
    assert_eq!(t.card().state, "red");
    wait_for("the rerun to lift the entry", 240, || entry(&t).is_none());
    let c = t.card();
    assert_eq!(c.full_state, "settled", "{}", c.line);
    // The rerun is proof for the card only.
    assert!(no_greens(&t));
}

#[test]
fn a_rerun_that_passed_before_a_restart_still_clears_the_card() {
    let mut t = world_red_files(ONE_TEST, &[("checks.sh", NAMED)]);
    land_fix(&t);
    assert_eq!(t.card().state, "red");
    wait_for("the rerun to lift the entry", 240, || entry(&t).is_none());
    t.w.d.shut_down();
    t.w.d = t.w.s.start();
    let c = t.card();
    assert_eq!(c.full_state, "settled", "{}", c.line);
}

/// `alpha` for a rerun that answers nothing of `a::b`: skipped, so not run.
const SKIPPED: &str =
    "#!/bin/sh\necho \"1..2\"\necho \"ok 1 - a::b # SKIP\"\necho \"ok 2 - a::z\"\n";

#[test]
fn an_entry_that_leaves_the_ledger_without_a_pass_clears_nothing() {
    let t = world_red_files(ONE_TEST, &[("checks.sh", SKIPPED)]);
    land_fix(&t);
    assert_eq!(t.card().state, "red");
    wait_for("the rerun to end", 240, || {
        !t.w.d.store.ledger_runs_since(0).unwrap().is_empty()
    });
    // Removed by hand, as an owner or an expiry would.
    let row = entry(&t).expect("a test that did not run stays in the ledger");
    t.w.d
        .store
        .remove_quarantine(&row.suite, &row.test)
        .unwrap();
    let c = t.card();
    assert_eq!(c.state, "red", "{}", c.line);
    assert!(c.line.ends_with("1 of 1 failures left"), "{}", c.line);
}

/// Lift the known-red entry of `a::b` with no pass the card reads, as a coverage wave does.
fn lift(t: &T) {
    let names = ["a::b".to_string()];
    let lifted = t.w.d.store.ledger_lift("alpha", &names).unwrap();
    assert_eq!(lifted, names);
}

impl T {
    fn an_hour_later(&self) {
        self.clock.set(self.clock.get() + 3_600_000);
    }
}

/// `alpha` for a rerun that does not run `a::b` while the file `skip.path` names exists.
const SKIPPED_WHILE: &str = r#"#!/bin/sh
if [ -f "$(cat skip.path)" ]; then
  echo "1..2"; echo "ok 1 - a::b # SKIP"; echo "ok 2 - a::z"; exit 0
fi
echo "1..1"; echo "ok 1 - a::b"
"#;

#[test]
fn an_entry_lifted_before_its_rerun_is_entered_again_and_the_pass_clears_the_card() {
    let dir = tempfile::tempdir().unwrap();
    let skip = dir.path().join("skip");
    std::fs::write(&skip, "").unwrap();
    let t = world_red_files(
        ONE_TEST,
        &[
            ("checks.sh", SKIPPED_WHILE),
            ("skip.path", skip.to_str().unwrap()),
        ],
    );
    land_fix(&t);
    assert_eq!(t.card().state, "red");
    wait_for("the rerun to end", 240, || {
        !t.w.d.store.ledger_runs_since(0).unwrap().is_empty()
    });
    lift(&t);
    std::fs::remove_file(&skip).unwrap();
    // A new tip: the rerun of the first one's tree would be answered from its evidence.
    t.land("two.txt");
    // Not at once: entries are paced.
    assert_eq!(t.card().state, "red");
    assert!(entry(&t).is_none());
    t.an_hour_later();
    assert_eq!(t.card().state, "red");
    assert!(entry(&t).is_some());
    wait_for("the second rerun to lift the entry", 240, || {
        mason_daemon::suites::rerun_owed_for(&t.w.d, "scratch");
        entry(&t).is_none()
    });
    let c = t.card();
    assert_eq!(c.full_state, "settled", "{}", c.line);
    assert!(no_greens(&t));
}

#[test]
fn progress_that_only_says_asked_is_asked_again() {
    let t = world_red_files(ONE_TEST, &[("checks.sh", SKIPPED)]);
    land_fix(&t);
    assert_eq!(t.card().state, "red");
    lift(&t);
    // What a daemon before this kept: the name in `asked`, and nothing about its entry.
    let store = &t.w.d.store;
    let text = store.ci_watch_state("scratch").unwrap().unwrap();
    let mut state: serde_json::Value = serde_json::from_str(&text).unwrap();
    let settled = state["settled"].as_object_mut().unwrap();
    settled.remove("entered");
    assert_eq!(settled["asked"], serde_json::json!(["a::b"]));
    store
        .put_ci_watch_state("scratch", &state.to_string(), t.clock.get())
        .unwrap();
    assert_eq!(t.card().state, "red");
    assert!(entry(&t).is_some());
}

#[test]
fn a_failure_is_entered_a_bounded_number_of_times() {
    let t = world_red_files(ONE_TEST, &[("checks.sh", SKIPPED)]);
    land_fix(&t);
    t.card();
    lift(&t);
    t.an_hour_later();
    t.card();
    // Looks while the ledger holds it use nothing up.
    for _ in 0..3 {
        t.an_hour_later();
        t.card();
    }
    lift(&t);
    t.card();
    // The third and last.
    lift(&t);
    for _ in 0..3 {
        t.an_hour_later();
        assert_eq!(t.card().state, "red");
        assert!(entry(&t).is_none());
    }
}

#[test]
fn a_quarantine_that_expired_does_not_use_up_the_entry() {
    let t = world_red_files(ONE_TEST, &[("checks.sh", SKIPPED)]);
    land_fix(&t);
    let now = mason_daemon::daemon::now_ms();
    let quarantine = |until: u64| {
        t.w.d
            .store
            .put_quarantine("alpha", "a::b", "owner", until, "flaky", now)
            .unwrap();
    };
    quarantine(now + 86_400_000);
    t.card();
    assert_eq!(entry(&t).unwrap().source, "owner");
    quarantine(now - 1);
    t.card();
    assert_eq!(entry(&t).unwrap().source, "base");
}

#[test]
fn a_rerun_that_passed_on_a_commit_without_the_fix_clears_nothing() {
    let t = world_red_files(ONE_TEST, &[("checks.sh", NAMED)]);
    // Another task lands and owns the entry: its rerun passes before the run's fix exists.
    let other = t.w.task("other", &[("x/other.txt", "1")]);
    wait_for("it to land", 240, || t.w.landed(other));
    let (before, _) = head(&t.w);
    let now = mason_daemon::daemon::now_ms();
    t.w.d
        .store
        .ledger_seen_red_with(
            "alpha",
            "a::b",
            "base",
            &t.red,
            now,
            "e",
            "scratch",
            now + mason_store::KNOWN_RED_TTL_MS,
        )
        .unwrap();
    t.w.d
        .store
        .ledger_set_fix("alpha", "a::b", other.0)
        .unwrap();
    mason_daemon::suites::resume_owed_reruns(&t.w.d);
    wait_for("the rerun to lift the entry", 240, || entry(&t).is_none());
    let kept = t.w.d.store.meta("ledger_passes:scratch").unwrap().unwrap();
    assert!(kept.contains(&before), "{kept}");
    land_fix(&t);
    let c = t.card();
    assert_eq!(c.state, "red", "{}", c.line);
    assert!(c.line.ends_with("1 of 1 failures left"), "{}", c.line);
}

/// An exit runner that runs out of time before `s2` the first time, and finds `s2` red once it
/// is asked alone. The base run in between passes, so the red is not excused.
const OUT_OF_TIME: &str = r#"#!/bin/sh
case "$MASON_EXIT_ONLY" in
  *s1.sh*)
    if [ ! -f "$(cat seen.path)" ]; then
      : > "$(cat seen.path)"
      echo "1..2"; echo "ok 1 - s1"; echo "not ok 2 - s2 (not run: out of time)"; exit 1
    fi
    echo "1..2"; echo "ok 1 - s1"; echo "ok 2 - s2" ;;
  *) echo "1..1"; echo "not ok 1 - s2"; exit 1 ;;
esac
"#;

#[test]
fn a_script_passed_before_an_exit_rerun_ran_out_of_time_is_kept() {
    let header = "[suite.alpha]\ncommand = \"sh checks.sh alpha\"\n";
    let definition = def();
    assert!(definition.contains(header));
    let definition = definition.replacen(
        header,
        "[suite.alpha]\ncommand = \"sh run-changed-exit-scripts.sh\"\n",
        1,
    );
    let dir = tempfile::tempdir().unwrap();
    let seen = dir.path().join("seen");
    let t = world_red_files(
        ONE_TEST,
        &[
            (".mason/mason.toml", &definition),
            ("run-changed-exit-scripts.sh", OUT_OF_TIME),
            ("seen.path", seen.to_str().unwrap()),
            ("scripts/exit/s1.sh", "exit 0\n"),
            ("scripts/exit/s2.sh", "exit 0\n"),
        ],
    );
    // Filed, never claimed: the rerun here is the only one.
    mason_daemon::attention::pause(&t.w.d, "", "claims", "test", 3600).unwrap();
    let fix = file_task_as(&t.w.d, "the fix", "x", true, TrustSource::Owner, false);
    let now = mason_daemon::daemon::now_ms();
    for test in ["s1", "s2"] {
        t.w.d
            .store
            .ledger_seen_red_with(
                "alpha",
                test,
                "base",
                &t.red,
                now,
                "e",
                "scratch",
                now + mason_store::KNOWN_RED_TTL_MS,
            )
            .unwrap();
        t.w.d.store.ledger_set_fix("alpha", test, fix.0).unwrap();
    }
    let report = mason_daemon::suites::ledger_run(&t.w.d, fix).unwrap();
    assert!(
        report.contains("not run (out of time), continuing"),
        "{report}"
    );
    let kept = t.w.d.store.meta("ledger_passes:scratch").unwrap().unwrap();
    assert!(
        kept.contains("\"s1\"") && !kept.contains("\"s2\""),
        "{kept}"
    );
}
