// SPDX-License-Identifier: GPL-3.0-or-later

//! #4318: one verdict per base commit, from a check that follows the tip. Real git, real suites,
//! the pass run by hand on a clock the test gives it. Nothing is timed.

use crate::support::lw::*;
use crate::support::{file_task, outside_path, sh, wait_for};
use mason_adapter_api::service::{CommitRun, JobFailure};
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::ci_watch::Rules;
use mason_core::rolling::Id;
use mason_core::{Effect, EventKind, Priority, TaskId, TrustSource};
use mason_daemon::base_verdict::{self, pass_at, State, Verdict};
use mason_daemon::basefold::{self, BaseFold};
use mason_daemon::ci_watch::Source;
use mason_daemon::rolling::{self, Coverage};
use mason_daemon::schedule::CiSpec;
use mason_daemon::views::Ctx;
use mason_protocol::{CiStatus, ViewKind};
use std::sync::Mutex;
use std::time::Duration;

const LANDING: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"before\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";

const T0: u64 = 1_000_000;

/// A push of `files`, seen by the daemon's clone.
fn push(w: &W, files: &[(&str, &str)], msg: &str) -> String {
    w.s.push_files(files, msg);
    sh(&w.s.repo, &["fetch", "-q", "--prune", "origin"]);
    sh(&w.s.repo, &["rev-parse", "origin/main"])
        .trim()
        .to_string()
}

fn one(w: &W, now: u64) -> Verdict {
    let [v]: [Verdict; 1] = pass_at(&w.d, now).try_into().unwrap();
    v
}

#[test]
fn a_moved_tip_is_checked_and_becomes_green() {
    let w = world(LANDING, &[]);
    assert_eq!(one(&w, T0).state, State::Green);
    // A tip with a verdict is not checked again.
    assert!(pass_at(&w.d, T0 + 1).is_empty());
    let tip = push(&w, &[("z/one.txt", "1\n")], "more work");
    let v = one(&w, T0 + 2);
    assert_eq!(
        (v.sha.as_str(), v.state),
        (tip.as_str(), State::Green),
        "{v:?}"
    );
    for part in [&v.compiled, &v.lint, &v.tests] {
        assert_eq!(part.state, State::Green, "{v:?}");
    }
    let kept = base_verdict::verdict_of(&w.d, "scratch", &tip).unwrap();
    assert_eq!(kept, v);
    assert_eq!(
        base_verdict::newest_green(&w.d, "scratch", std::slice::from_ref(&tip)),
        Some(tip)
    );
}

#[test]
fn tips_that_pass_by_during_a_check_are_skipped_for_the_newest() {
    let w = world(LANDING, &[]);
    let gate = w.s.root.path().join("gate");
    std::fs::write(&gate, "").unwrap();
    let held = push(
        &w,
        &[("z/gate.integration", gate.to_str().unwrap())],
        "held",
    );
    let d = w.d.clone();
    let running = std::thread::spawn(move || pass_at(&d, T0));
    let entered = w.s.root.path().join("gate.entered");
    wait_for("the check to start", 300, || entered.exists());
    let passed = push(&w, &[("z/two.txt", "2\n")], "passes by");
    let newest = push(&w, &[("z/three.txt", "3\n")], "the newest");
    std::fs::remove_file(&gate).unwrap();
    let got: Vec<String> = running.join().unwrap().into_iter().map(|v| v.sha).collect();
    assert_eq!(got, [held, newest]);
    assert!(base_verdict::verdict_of(&w.d, "scratch", &passed).is_none());
}

#[test]
fn a_blocking_red_confirmed_by_a_rerun_makes_the_commit_red_by_name() {
    let w = world(LANDING, &[]);
    assert_eq!(one(&w, T0).state, State::Green);
    push(&w, &[("z/red.integration", "x\n")], "break it");
    let v = one(&w, T0 + 1);
    assert_eq!(v.state, State::Red, "{v:?}");
    assert_eq!(v.tests.state, State::Red, "{v:?}");
    assert_eq!(v.lint.state, State::Green, "{v:?}");
    assert_eq!(v.reds.len(), 1, "{v:?}");
    assert_eq!(v.reds[0].test, "integration", "{v:?}");
    assert!(v.reds[0].fix.is_some() && !v.reds[0].known, "{v:?}");
    // Still on the known-red ledger at a later tip: an excuse for a task is not a green base.
    push(&w, &[("z/after.txt", "x\n")], "work on top");
    let next = one(&w, T0 + 2);
    assert_eq!(next.state, State::Red, "{next:?}");
    assert!(next.reds[0].known, "{next:?}");
    assert_eq!(next.reds[0].fix, v.reds[0].fix);
}

const GROUPS: &str =
    "\n[test_groups.fast]\nup_to_s = 1\nsteps = [\"develop\", \"testing\", \"nightly\"]\n\n\
    [test_groups.slow]\nsteps = [\"develop\", \"testing\", \"nightly\"]\non_red = \"warn\"\n";

#[test]
fn a_warn_test_a_cut_run_and_a_missing_runner_never_make_it_red() {
    // Red only in a `warn` group.
    let w = world_with(LANDING, &|_| GROUPS.to_string(), &[]);
    let slow = [("integration".to_string(), 60_000)];
    w.d.store
        .record_test_times(
            "scratch",
            "integration",
            "local",
            &slow,
            mason_daemon::daemon::now_ms(),
        )
        .unwrap();
    push(&w, &[("z/red.integration", "x\n")], "break a slow test");
    let v = one(&w, T0);
    assert_eq!(v.state, State::Green, "{v:?}");
    // A lint run cut off at its time limit gave no answer.
    let w = world_built_tweaked(LANDING, "", &[], false, &|d| {
        d.replace(
            "command = \"sh checks.sh lint\"",
            "command = \"sleep 30\"\ntimeout = \"1s\"",
        )
    });
    let v = one(&w, T0);
    assert_eq!(v.state, State::Untested, "{v:?}");
    assert_eq!(v.lint.state, State::Untested, "{v:?}");
    assert!(v.reds.is_empty(), "{v:?}");
    // It is tried again once it has stood a while, not before.
    assert!(pass_at(&w.d, T0 + 1).is_empty());
    assert_eq!(pass_at(&w.d, T0 + base_verdict::RETRY_MS).len(), 1);
}

const EXIT_SUITE: &str =
    "\n[suite.exit-scripts]\ncommand = \"bash scripts/run-changed-exit-scripts.sh\"\n\
    parser = \"tap\"\nmin_tests = 1\nlevel = \"unit\"\n";

/// Runs the scripts asked for, or all of them.
const RUNNER: &str = r#"#!/bin/bash
list="${MASON_EXIT_ONLY:-$(ls scripts/exit/*.sh)}"
echo 1..$(echo $list | wc -w)
i=0; rc=0
for p in $list; do
  i=$((i + 1)); n=$(basename "$p" .sh)
  if bash "scripts/exit/$n.sh"; then echo "ok $i - $n"; else echo "not ok $i - $n"; rc=1; fi
done
exit $rc
"#;

/// Every change reaches every test.
struct All;

impl Coverage for All {
    fn changed(&self, _: &Id, _: &[String]) -> bool {
        true
    }
}

#[test]
fn an_exit_script_no_landed_change_picked_files_a_fix_and_leaves_it_green() {
    let landing = format!("{LANDING}[[tier]]\nname = \"exit\"\nsuites = [\"exit-scripts\"]\n");
    let w = world_built_tweaked(
        &landing,
        "",
        &[
            ("scripts/run-changed-exit-scripts.sh", RUNNER),
            ("scripts/exit/s1.sh", "exit 1\n"),
            // Both systems have a row, so the slice's record matches this machine's.
            ("scripts/exit/macos-only.txt", "s1 test\n"),
        ],
        false,
        &|d| format!("{d}{EXIT_SUITE}"),
    );
    push(&w, &[("z/start.txt", "x\n")], "work after the scripts");
    assert_eq!(one(&w, T0).state, State::Green);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let spec = CiSpec {
        suites: vec!["exit-scripts".into()],
        ..Default::default()
    };
    let said = rolling::pass(
        &w.d,
        pid,
        "roll",
        &spec,
        &All,
        mason_daemon::daemon::now_ms(),
    );
    assert!(said.contains("1 red; filed #"), "{said}");
    push(&w, &[("z/more.txt", "x\n")], "more work");
    let v = one(&w, T0 + 1);
    assert_eq!(v.state, State::Green, "{v:?}");
    // A script a landed change adds is picked, and its red is the commit's.
    push(
        &w,
        &[("scripts/exit/s2.sh", "exit 1\n")],
        "a red script of its own",
    );
    let v = one(&w, T0 + 2);
    assert_eq!(v.state, State::Red, "{v:?}");
    assert!(v.reds.iter().all(|r| r.test == "s2"), "{v:?}");
}

#[test]
fn a_direct_push_merged_in_by_a_batch_is_tested() {
    let w = world(LANDING, &[]);
    push(&w, &[("z/start.txt", "x\n")], "start");
    assert_eq!(one(&w, T0).state, State::Green);
    // A hand push lands on a side branch and a batch merges it into itself: it is on no
    // first-parent path of the base.
    let dir = w.s.root.path().join("pusher");
    sh(&dir, &["checkout", "-q", "-b", "hand"]);
    std::fs::create_dir_all(dir.join("z")).unwrap();
    std::fs::write(dir.join("z/red.integration"), "x\n").unwrap();
    sh(&dir, &["add", "-A"]);
    sh(&dir, &["commit", "-q", "-m", "hand push"]);
    sh(&dir, &["checkout", "-q", "main"]);
    std::fs::write(dir.join("z/batch.txt"), "x\n").unwrap();
    sh(&dir, &["add", "-A"]);
    sh(&dir, &["commit", "-q", "-m", "batch work"]);
    sh(
        &dir,
        &["merge", "-q", "--no-ff", "-m", "batch merges it", "hand"],
    );
    sh(&dir, &["push", "-q", "origin", "main"]);
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    let v = one(&w, T0 + 1);
    assert_eq!(v.state, State::Red, "{v:?}");
}

#[test]
fn the_verdict_and_a_cut_check_survive_a_restart() {
    let mut w = world(LANDING, &[]);
    let first = one(&w, T0);
    let cut = push(&w, &[("z/cut.txt", "x\n")], "cut");
    // The row a check leaves when the daemon ends during it.
    w.d.store
        .put_base_verdict(&mason_store::BaseVerdictRow {
            project: "scratch".into(),
            sha: cut.clone(),
            state: "untested".into(),
            body: "{}".into(),
            checking: true,
            at_ms: T0,
        })
        .unwrap();
    let newest = push(&w, &[("z/newer.txt", "x\n")], "newer");
    w.d.shut_down();
    w.d = w.s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.debt_interval = Duration::ZERO;
    });
    assert_eq!(
        base_verdict::verdict_of(&w.d, "scratch", &first.sha),
        Some(first)
    );
    let got: Vec<(String, State)> = pass_at(&w.d, T0 + 1)
        .into_iter()
        .map(|v| (v.sha, v.state))
        .collect();
    assert_eq!(got, [(cut, State::Green), (newest, State::Green)]);
}

/// A world with a first, green verdict, whose agents record the commit they start on. Each writes
/// a file of its own: the fix task's agent runs beside the new task's.
fn started_world() -> (W, String, std::path::PathBuf) {
    let w = world(LANDING, &[]);
    let green = one(&w, T0).sha;
    let out = outside_path("base-verdict-heads");
    std::fs::create_dir_all(&out).unwrap();
    let record = format!(
        "f={o}/$(git rev-parse --abbrev-ref HEAD | tr / _); git rev-parse HEAD > $f.tmp && mv $f.tmp $f",
        o = out.display()
    );
    std::fs::write(
        &w.s.script,
        serde_json::json!({"steps": {"develop": [[{"sh": record}]]}}).to_string(),
    )
    .unwrap();
    (w, green, out)
}

/// The commit task `t`'s develop agent started on.
fn head_at_start(w: &W, out: &std::path::Path, t: TaskId) -> String {
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let branch = w.d.project(pid).unwrap().branch(t.0).replace('/', "_");
    let file = out.join(branch);
    wait_for("the agent to start", 300, || file.exists());
    std::fs::read_to_string(file).unwrap().trim().to_string()
}

/// File urgent work, which a build red does not hold back, and let the scheduler claim.
fn urgent(w: &W) -> TaskId {
    let project = w.d.project_id_by_name("scratch").unwrap();
    let filed =
        w.d.emit(EventKind::TaskFiled {
            project,
            title: "new work".into(),
            body: "Please do: new work".into(),
            priority: Priority::Urgent,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    let t = filed
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap();
    mason_daemon::attention::resume(&w.d, "", "claims").unwrap();
    t
}

fn route_of(w: &W, t: TaskId) -> String {
    let world = w.d.world().unwrap();
    Ctx::new(&w.d, &world).task_detail(t.0).unwrap().route
}

#[test]
fn a_new_task_starts_at_the_last_green_commit_when_the_tip_does_not_build() {
    let (w, green, out) = started_world();
    let tip = push(&w, &[("z/red.lint", "x\n")], "break lint");
    let v = one(&w, T0 + 1);
    assert_eq!(v.lint.state, State::Red, "{v:?}");
    let t = urgent(&w);
    assert_eq!(head_at_start(&w, &out, t), green);
    let line = format!(
        "started at {}, the last green commit, because main does not build at {}",
        &green[..7],
        &tip[..7]
    );
    assert!(route_of(&w, t).contains(&line), "{}", route_of(&w, t));
}

#[test]
fn a_new_task_starts_at_the_tip_when_only_a_named_test_is_red() {
    let (w, _, out) = started_world();
    let tip = push(&w, &[("z/red.integration", "x\n")], "break a test");
    assert_eq!(one(&w, T0 + 1).state, State::Red);
    let t = urgent(&w);
    assert_eq!(head_at_start(&w, &out, t), tip);
    assert!(!route_of(&w, t).contains("started at"));
}

#[test]
fn a_red_fix_starts_at_the_tip_that_does_not_build() {
    let (w, _, out) = started_world();
    let tip = push(&w, &[("z/red.lint", "x\n")], "break lint");
    let v = one(&w, T0 + 1);
    // The fix task the check itself filed.
    let fix = TaskId(v.reds[0].fix.expect("a fix task"));
    mason_daemon::attention::resume(&w.d, "", "claims").unwrap();
    assert_eq!(head_at_start(&w, &out, fix), tip);
}

#[test]
fn a_started_task_does_not_fold_in_a_tip_that_does_not_build() {
    let w = world(LANDING, &[]);
    one(&w, T0);
    let t = file_task(&w.d, "under way");
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let p = w.d.project(pid).unwrap().clone();
    let (wt, branch) = (p.worktree(&w.d.cfg, t.0), p.branch(t.0));
    base_verdict::ensure_task_worktree(&w.d, &p, t, &wt, &branch).unwrap();
    let head = || sh(&wt, &["rev-parse", "HEAD"]).trim().to_string();
    let start = head();
    let fold = || {
        let broken = base_verdict::held_back(&w.d, &p, t);
        basefold::before_check(&wt, &p.base_ref(), broken, true, 0)
    };
    let tip = push(&w, &[("z/red.lint", "x\n")], "break lint");
    one(&w, T0 + 1);
    assert_eq!(fold(), BaseFold::Broken(1, tip));
    assert_eq!(head(), start);
    // Once a tip builds again, it is folded in.
    sh(&w.s.root.path().join("pusher"), &["rm", "-q", "z/red.lint"]);
    push(&w, &[("z/mended.txt", "x\n")], "mend it");
    one(&w, T0 + 2);
    assert!(matches!(fold(), BaseFold::Merged(2)), "{:?}", head());
}

#[derive(Default)]
struct Host {
    runs: Mutex<Vec<ActionsRun>>,
}

impl Source for Host {
    fn runs(&self, _branch: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(self.runs.lock().unwrap().clone())
    }
    fn jobs(&self, _run: u64) -> Result<Vec<ActionsJob>, String> {
        Ok(vec![])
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
    fn red_jobs(&self, _run: &str, wf: &str) -> Vec<JobFailure> {
        vec![JobFailure {
            workflow: wf.into(),
            job: "tests".into(),
            infra: None,
            log: None,
            url: None,
            ..Default::default()
        }]
    }
}

fn card(w: &W) -> CiStatus {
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

#[test]
fn the_card_follows_the_verdict_and_not_the_nightly() {
    let w = world_with(
        LANDING,
        &|_| {
            "[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"true\"\ncancel = \"true\"\npoll_s = 100000\ntimeout_s = 120\n".to_string()
        },
        &[],
    );
    let run = |id: u64, sha: &str, at: u64, conc: &str, event: &str| ActionsRun {
        id,
        workflow: if event == "push" {
            "Lint".into()
        } else {
            "CI".into()
        },
        sha: sha.into(),
        url: format!("https://github.com/o/r/actions/runs/{id}"),
        created_ms: at,
        conclusion: Some(conc.into()),
        event: event.into(),
    };
    let tip = sh(&w.s.repo, &["rev-parse", "origin/main"])
        .trim()
        .to_string();
    let host = Host::default();
    *host.runs.lock().unwrap() = vec![
        run(2, &tip, 2000, "success", "push"),
        run(1, &tip, 1000, "failure", "workflow_dispatch"),
    ];
    let rules = Rules {
        workflows: vec![],
        exclude: vec![],
        gate: None,
        agreement: 2,
        red_ticket_after_ms: 3 * 3_600_000,
        max_open_auto: 2,
        freeze_on_gate: false,
        auto_approve: false,
        auto_approve_max: 5,
        auto_revert: false,
        dry_run: true,
        max_reverts_per_day: 1,
    };
    let pid = w.d.project_id_by_name("scratch").unwrap();
    mason_daemon::ci_watch::pass(&w.d, pid, &rules, &host, mason_daemon::daemon::now_ms()).unwrap();
    // With no verdict the red full run is all there is to go by.
    assert_eq!(card(&w).state, "red");
    assert_eq!(one(&w, mason_daemon::daemon::now_ms()).state, State::Green);
    let c = card(&w);
    assert_eq!(
        (c.state.as_str(), c.full_state.as_str()),
        ("green", "red"),
        "{c:?}"
    );
    assert!(c.line.contains("main green at"), "{}", c.line);
    push(&w, &[("z/red.integration", "x\n")], "break it");
    one(&w, mason_daemon::daemon::now_ms());
    let c = card(&w);
    assert_eq!(c.state, "red", "{c:?}");
    assert!(
        c.line.contains("main red at") && c.line.contains("integration"),
        "{}",
        c.line
    );
    assert!(c.line.contains("last green"), "{}", c.line);
}
