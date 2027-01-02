// SPDX-License-Identifier: GPL-3.0-or-later

//! A red of only `warn` test group tests is a warning (`docs/test-groups.md`): it sends nothing
//! back, splits no batch, files no task, holds nothing and records no green for the failed test.
//! Any other red is as before. `t_slow` has a recorded time in the `warn` group, `t_fast` one in
//! an ordinary group and `t_new` none. No timing is asserted.

use crate::ci_schedule::{finished, following, row, spec, Fake};
use crate::support;
use mason_adapter_api::service::{CommitRun, JobFailure};
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::ci_watch::Rules;
use mason_core::full_test as full;
use mason_core::*;
use mason_daemon::ci_schedule::{follow, suites_as, Go, Repo};
use mason_daemon::ci_watch::{pass, Source};
use mason_daemon::schedule::CiSpec;
use mason_daemon::views::Ctx;
use mason_daemon::Daemon;
use mason_protocol::{CiStatus, ViewKind};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use support::lw::*;
use support::*;

const GROUPS: &str =
    "\n[test_groups.fast]\nup_to_s = 1\nsteps = [\"develop\", \"testing\", \"nightly\"]\n\n\
    [test_groups.slow]\nsteps = [\"develop\", \"testing\", \"nightly\"]\non_red = \"warn\"\n";

/// Red, naming each, for every `red.NAME` file in the tree. A `build.*` file adds a build error,
/// a `crash.*` file kills the command after its results and an `under.*` file exits as a shell
/// does for a child that was killed.
const CHECKS: &str = r#"#!/bin/sh
has() { [ -n "$(find . -name "$1" -not -path "./.git/*")" ]; }
case "$1" in integration|checks) ;; *) echo "1..1"; echo "ok 1 - $1"; exit 0;; esac
i=0
for n in $(find . -name 'red.*' -not -path './.git/*' | sed 's|.*/red[.]||' | sort); do
  i=$((i + 1)); echo "not ok $i - $n"
done
has 'build.*' && echo 'error: could not compile `x` (lib test)'
if [ $i -eq 0 ]; then echo "ok 1 - fine"; echo "1..1"; exit 0; fi
echo "1..$i"
has 'crash.*' && kill -9 $$
has 'under.*' && exit 137
exit 1
"#;

fn times(d: &Daemon, suite: &str) {
    let now = mason_daemon::daemon::now_ms();
    let of = [("t_slow".to_string(), 60_000), ("t_fast".to_string(), 10)];
    d.store
        .record_test_times("scratch", suite, "local", &of, now)
        .unwrap();
}

fn nothing_kept_for_the_failed_test(d: &Daemon) {
    let ledger = d.store.ledger().unwrap();
    assert!(ledger.is_empty(), "{ledger:?}");
}

const LANDING: &str =
    "window = \"2s\"\nmax_size = 3\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

fn landing_world() -> W {
    let w = world_with(LANDING, &|_| GROUPS.to_string(), &[("checks.sh", CHECKS)]);
    times(&w.d, "integration");
    w
}

#[test]
fn a_batch_red_only_in_a_warn_group_lands_without_a_split() {
    let w = landing_world();
    let a = w.task("one", &[("x/red.t_slow", "slow")]);
    let b = w.task("two", &[("x/two.txt", "2")]);
    wait_for("both to land", 240, || w.landed(a) && w.landed(b));
    assert!(w.sent_back(a).is_none() && w.sent_back(b).is_none());
    // What a client can show as yellow: the suite run and the named test.
    let world = w.d.world().unwrap();
    let details: Vec<_> = (1..5)
        .map(|batch| Ctx::new(&w.d, &world).batch_detail(batch))
        .collect();
    let results: Vec<&str> = details
        .iter()
        .flat_map(|b| &b.suite_runs)
        .filter(|r| r.suite == "integration")
        .map(|r| r.result.as_str())
        .collect();
    assert!(results.iter().any(|r| r == &"warn"), "{results:?}");
    assert!(!results.iter().any(|r| r == &"red"), "{results:?}");
    let outcomes: Vec<&str> = details
        .iter()
        .flat_map(|b| &b.red_tests)
        .filter(|t| t.name == "t_slow")
        .map(|t| t.outcome.as_str())
        .collect();
    assert!(!outcomes.is_empty(), "the warned test is listed");
    assert!(outcomes.iter().all(|o| o == &"warned"), "{outcomes:?}");
    nothing_kept_for_the_failed_test(&w.d);
    assert!(w
        .d
        .store
        .suite_green_bases("scratch", "integration")
        .unwrap()
        .is_empty());
}

#[test]
fn a_batch_red_on_an_ordinary_or_unmeasured_test_still_goes_back() {
    for bad in ["x/red.t_fast", "x/red.t_new"] {
        let w = landing_world();
        let a = w.task("one", &[("x/red.t_slow", "slow")]);
        let b = w.task("bad", &[(bad, "this task's own")]);
        wait_for("the warned task to land", 240, || w.landed(a));
        wait_for("the culprit to go back", 120, || w.sent_back(b).is_some());
        assert!(!w.on_main(bad), "{bad}");
    }
}

const STEP_DEF: &str = r#"schema = 1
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
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh checks"
parser = "tap"
min_tests = 1
level = "unit"
"#;

/// A project with a test step, whose task commits the files `adds`.
fn step_world(adds: &str) -> (W, TaskId) {
    let commit = json!([
        {"sh": format!("mkdir -p x && for f in {adds}; do echo y > x/$f; done && git add -A && git -c user.name=t -c user.email=t@t commit -qm add")},
        {"call": {"tool": "submit_change", "args": {"summary": "add", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("true", json!({"steps": {"develop": [commit]}}));
    s.write_project("scratch", "true", GROUPS);
    s.push_files(
        &[(".mason/mason.toml", STEP_DEF), ("checks.sh", CHECKS)],
        "setup",
    );
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    times(&d, "checks");
    let t = file_task_as(&d, "Add it", "Please.", true, TrustSource::Owner, false);
    (W { s, d }, t)
}

#[test]
fn a_warn_only_red_in_the_test_step_does_not_send_the_task_back() {
    let (w, t) = step_world("red.t_slow");
    wait_state(&w.d, t, State::Landed, 180);
    assert!(w.sent_back(t).is_none());
    nothing_kept_for_the_failed_test(&w.d);
}

#[test]
fn any_other_red_in_the_test_step_sends_the_task_back() {
    for adds in [
        "red.t_slow red.t_fast",
        "red.t_new",
        "red.t_slow build.x",
        "red.t_slow crash.x",
        "red.t_slow under.x",
    ] {
        let (w, t) = step_world(adds);
        // A task that landed can no longer go back: say which case at once.
        wait_poll(&format!("{adds}: the task to go back"), 180, || {
            if w.sent_back(t).is_some() {
                Poll::Done
            } else if state_of(&w.d, t) == State::Landed {
                Poll::Never("it landed".into())
            } else {
                Poll::Pending
            }
        });
        assert!(!w.on_main("x/red.t_slow"), "{adds}");
    }
}

struct Tip {
    d: Arc<Daemon>,
    pid: ProjectId,
}

impl Repo for Tip {
    fn fetch(&self) -> Result<(), String> {
        self.d.fetch_remote(self.pid)
    }
    fn tip(&self) -> Result<String, String> {
        let p = self.d.project(self.pid).ok_or("no project")?.clone();
        mason_landing::git::run(&p.path, &["rev-parse", &p.base_ref()])
            .map(|s| s.trim().to_string())
            .map_err(|e| e.to_string())
    }
    fn file_at_tip(&self, _path: &str) -> Result<String, String> {
        Err("no such file".into())
    }
    fn changed_since(&self, _sha: &str) -> Option<Vec<String>> {
        None
    }
}

fn projects_card(d: &Arc<Daemon>) -> (CiStatus, String) {
    let world = d.world().unwrap();
    let body = Ctx::new(d, &world)
        .view(ViewKind::Projects, "", 0, "", 0, 0)
        .and_then(|v| v.body);
    let Some(mason_protocol::view::Body::Projects(p)) = body else {
        panic!("no projects view");
    };
    let card = p.cards.into_iter().next().unwrap();
    let health = format!("{:?}", card.health);
    (card.ci.expect("a ci field"), health)
}

#[test]
fn a_scheduled_full_run_red_only_in_a_warn_group_files_nothing_and_the_card_says_warn() {
    let s = Scratch::new("true", happy_script());
    s.write_project("scratch", "true", GROUPS);
    s.push_files(
        &[
            (".mason/mason.toml", STEP_DEF),
            ("checks.sh", CHECKS),
            ("x/red.t_slow", "slow"),
        ],
        "setup",
    );
    let d = s.start_with(|c| {
        c.max_concurrent = 0;
        c.debt_interval = Duration::ZERO;
    });
    times(&d, "checks");
    let pid = d.project_id_by_name("scratch").unwrap();
    let ci = CiSpec {
        suites: vec!["checks".into()],
        ..Default::default()
    };
    let go = Go {
        schedule: "full",
        trigger: full::NIGHTLY,
        force: false,
    };
    let repo = Tip { d: d.clone(), pid };
    // A debt on the tip's suite, which only a green of it pays.
    d.store
        .add_debt(9, "scratch", "suite:checks", "skipped", "brian", false, 0)
        .unwrap();
    let debt = d.store.debts(Some(9), true).unwrap()[0].id;
    d.store.set_debt_landed(debt, &repo.tip().unwrap()).unwrap();
    let said = suites_as(&d, pid, &ci, &repo, 1_000, &go);
    assert!(
        said.contains("warning: long tests failed: t_slow"),
        "{said}"
    );
    // No task: a red-fix task of any priority would start the red pause.
    let tasks = d.world().unwrap().tasks.len();
    assert_eq!(tasks, 0, "{said}");
    nothing_kept_for_the_failed_test(&d);
    assert!(d
        .store
        .suite_green_bases("scratch", "checks")
        .unwrap()
        .is_empty());
    let rows = d.store.full_tests("scratch", "full").unwrap();
    assert_eq!(rows[0].verdict, full::GREEN);
    assert!(rows[0].note.contains("t_slow"), "{}", rows[0].note);
    assert_eq!(d.store.debts(Some(9), true).unwrap().len(), 1, "{said}");
    let (card, health) = projects_card(&d);
    assert_eq!(card.full_state, "warn", "{card:?}");
    assert!(health.contains("Long tests failed"), "{health}");
}

/// What a cargo CI job says when `failed` are its only failures and every target ran.
fn job_log(failed: &[&str]) -> String {
    let mut s = format!("running {} tests\n", failed.len());
    for t in failed {
        s.push_str(&format!("test {t} ... FAILED\n"));
    }
    s.push_str(&format!(
        "test result: FAILED. 0 passed; {} failed; 0 ignored\n\
         error: test failed, to rerun pass `-p a --lib`\n\
         error: 1 target failed:\n    `-p a --lib`\n",
        failed.len()
    ));
    s
}

const CI_SUITE: &str = "\n[suite.cargo]\ncommand = \"true\"\nparser = \"tap\"\nmin_tests = 1\nlevel = \"unit\"\nci_jobs = [\"alpha/*\", \"tests\"]\n";

#[test]
fn a_ci_full_run_red_only_in_a_warn_group_files_nothing() {
    for (failed, warned) in [(&["t_slow"][..], true), (&["t_slow", "t_fast"], false)] {
        let s = Scratch::new("true", happy_script());
        s.write_project("scratch", "true", GROUPS);
        let def = format!("{STEP_DEF}{CI_SUITE}");
        s.push_files(&[(".mason/mason.toml", &def)], "setup");
        let d = s.start_with(|c| c.max_concurrent = 0);
        times(&d, "cargo");
        let pid = d.project_id_by_name("scratch").unwrap();
        d.store
            .add_full_test(&mason_store::FullTestRow {
                project: "scratch".into(),
                schedule: "nightly".into(),
                commit: "tipsha".into(),
                trigger: "nightly".into(),
                started_ms: 3,
                ..Default::default()
            })
            .unwrap();
        let f = Fake::default();
        let red = [("alpha/linux", "failure")];
        finished(&f, 9, &red, &red);
        for job in [900, 950] {
            f.logs.lock().unwrap().insert(job, job_log(failed));
        }
        let mut r = row();
        r.follow = following(9, 500);
        for at in 0..6 {
            let repo = crate::ci_schedule::repo_at("tipsha", None);
            follow(&d, pid, &spec(6), "nightly", &f, &repo, &mut r, 1_000 + at);
            if r.follow.is_empty() {
                break;
            }
        }
        let rows = d.store.full_tests("scratch", "nightly").unwrap();
        let tasks = d.world().unwrap().tasks.len();
        let verdict = if warned { full::GREEN } else { full::RED };
        assert_eq!(rows[0].verdict, verdict, "{failed:?}");
        assert_eq!(tasks == 0, warned, "{failed:?}");
        // The warned test is said on the run either way; only the ordinary one is filed.
        let note = &rows[0].note;
        assert!(
            note.contains("warning: long tests failed: t_slow"),
            "{note}"
        );
    }
}

struct Ci {
    run: ActionsRun,
    log: String,
}

impl Source for Ci {
    fn runs(&self, _branch: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(vec![self.run.clone()])
    }
    fn jobs(&self, _run: u64) -> Result<Vec<ActionsJob>, String> {
        Ok(vec![ActionsJob {
            id: 77,
            name: "tests".into(),
            conclusion: self.run.conclusion.clone(),
            status: "completed".into(),
        }])
    }
    fn log_tail(&self, _job: u64) -> Option<String> {
        Some(self.log.clone())
    }
    fn commit_runs(&self, _sha: &str) -> Result<Vec<CommitRun>, String> {
        Ok(vec![CommitRun {
            workflow: self.run.workflow.clone(),
            path: String::new(),
            event: "push".into(),
            status: "completed".into(),
            conclusion: self.run.conclusion.clone(),
            url: self.run.url.clone(),
            id: self.run.id.to_string(),
            attempt: 1,
        }])
    }
    fn red_jobs(&self, _run: &str, workflow: &str) -> Vec<JobFailure> {
        vec![JobFailure {
            workflow: workflow.into(),
            job: "tests".into(),
            infra: None,
            log: None,
            url: None,
            ..Default::default()
        }]
    }
}

#[test]
fn a_ci_push_red_only_in_a_warn_group_shows_warn_and_files_nothing() {
    for (failed, state) in [("t_slow", "warn"), ("t_fast", "red")] {
        let def = format!("{STEP_DEF}{CI_SUITE}");
        let w = world_with(
            LANDING,
            &|_| {
                format!("{GROUPS}[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"true\"\ncancel = \"true\"\npoll_s = 100000\ntimeout_s = 120\n")
            },
            &[(".mason/mason.toml", &def)],
        );
        times(&w.d, "cargo");
        let ci = |id: u64, sha: &str, conclusion: &str| Ci {
            run: ActionsRun {
                id,
                workflow: "CI".into(),
                sha: sha.repeat(40),
                url: format!("https://github.com/o/r/actions/runs/{id}"),
                created_ms: id * 1000,
                conclusion: Some(conclusion.into()),
                event: "push".into(),
            },
            log: job_log(&[failed]),
        };
        let rules = Rules {
            workflows: vec![],
            exclude: vec![],
            gate: Some("tests".into()),
            agreement: 1,
            red_ticket_after_ms: 3 * 3_600_000,
            max_open_auto: 2,
            freeze_on_gate: true,
            auto_approve: false,
            auto_approve_max: 5,
            auto_revert: false,
            dry_run: false,
            max_reverts_per_day: 1,
        };
        let pid = w.d.project_id_by_name("scratch").unwrap();
        // The first pass only seeds what was seen.
        for run in [ci(4, "a", "success"), ci(5, "b", "failure")] {
            pass(&w.d, pid, &rules, &run, mason_daemon::daemon::now_ms()).unwrap();
        }
        assert_eq!(projects_card(&w.d).0.state, state, "{failed}");
        // No fix task, so no red pause, and nothing frozen.
        let tasks = w.d.world().unwrap().tasks.len();
        assert_eq!(tasks == 0, state == "warn", "{failed}");
        if state == "warn" {
            assert!(w.d.store.freezes().unwrap().is_empty());
        }
    }
}

/// The ledger entry that names task `t` as the fix of `test`.
fn filed_to_fix(w: &W, suite: &str, test: &str, t: TaskId) {
    let now = mason_daemon::daemon::now_ms();
    w.d.store
        .ledger_seen_red(suite, test, "base", "0123456789abcdef", now)
        .unwrap();
    w.d.store.ledger_set_fix(suite, test, t.0).unwrap();
}

/// The landing minimum runs a skipped task's new tests by name.
#[test]
fn a_new_test_of_a_skipped_task_that_only_warns_lands_unless_the_task_was_to_fix_it() {
    for fixing in [false, true] {
        let w = world_new_tests("window = \"5s\"\nmax_size = 1\n");
        let file = w.s.config_dir.join("projects/scratch.toml");
        let toml = std::fs::read_to_string(&file).unwrap();
        std::fs::write(
            &file,
            toml.replace("\n[agent_env]", &format!("{GROUPS}\n[agent_env]")),
        )
        .unwrap();
        w.d.reload_registration("scratch").unwrap();
        let now = mason_daemon::daemon::now_ms();
        let slow = [("m::adds_bad".to_string(), 60_000)];
        w.d.store
            .record_test_times("scratch", "alpha", "local", &slow, now)
            .unwrap();
        // The groups were sorted at the reload: sort the new time in, as a run does.
        let name = ["m::adds_bad".to_string()];
        mason_daemon::test_groups::refresh(&w.d, "scratch", "alpha", &name);
        let t = w.task_with(
            "bad",
            &[("x/bad.rs", "#[test]\nfn adds_bad() {}\n")],
            |w, t| {
                w.d.store
                    .add_debt(
                        t.0,
                        "scratch",
                        mason_daemon::suites::ALL_TESTS,
                        "owner skipped",
                        "brian",
                        false,
                        0,
                    )
                    .unwrap();
                if fixing {
                    filed_to_fix(w, "alpha", "m::adds_bad", t);
                }
            },
        );
        wait_for("it to land or go back", 180, || {
            w.landed(t) || w.sent_back(t).is_some()
        });
        assert_eq!(w.landed(t), !fixing, "{fixing}: {:?}", w.sent_back(t));
    }
}

/// The re-test of a moved base runs the project's test command.
#[test]
fn a_retest_that_only_warns_lands_unless_a_member_was_to_fix_the_test() {
    for fixing in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let started = dir.path().join("started");
        let hook = format!("echo x >> {}; sleep 2", started.display());
        let test_cmd = "echo 'test t_slow ... FAILED'; exit 1";
        let w = world_assembled(&|_| GROUPS.to_string(), &hook, test_cmd);
        times(&w.d, "cargo-workspace");
        let t = w.task_with("moves", &[("x/m.txt", "1")], |w, t| {
            if fixing {
                filed_to_fix(w, "cargo-workspace", "t_slow", t);
            }
        });
        wait_for("the batch to be assembled", 90, || started.exists());
        w.s.push_files(&[("other.txt", "o")], "the base moves");
        // A red re-test assembles the batch again on the new base; this world has no tier that
        // would then send the task back.
        wait_for("it to land", 180, || w.landed(t));
        let assembled = std::fs::read_to_string(&started).unwrap().lines().count();
        assert_eq!(assembled > 1, fixing, "assembled {assembled} times");
    }
}

/// The names GitHub gives the three operating systems' cargo jobs; only the first is a job the
/// cargo suite says it proves.
const JOBS: [&str; 3] = [
    "test (ubuntu-latest, daemon, 1)",
    "test-macos (macos-latest, daemon, 1)",
    "windows",
];

/// A job's log as GitHub serves it: stamped, with cargo's colours.
fn github_log(failed: &[&str]) -> String {
    let coloured = job_log(failed).replace("error:", "\u{1b}[1m\u{1b}[91merror\u{1b}[0m:");
    coloured
        .lines()
        .map(|l| format!("2026-12-26T01:00:00.1234567Z {l}\r\n"))
        .collect()
}

#[test]
fn a_github_full_run_warns_for_every_operating_system_and_only_when_all_of_it_warns() {
    let whole = |failed: &[&str]| github_log(failed);
    let cut = github_log(&["t_slow"])
        .split("2026-12-26T01:00:00.1234567Z \u{1b}[1m\u{1b}[91merror\u{1b}[0m: 1 target")
        .next()
        .unwrap()
        .to_string();
    for (what, last, warned) in [
        ("warn only", whole(&["t_slow"]), true),
        (
            "one ordinary failure beside it",
            whole(&["t_slow", "t_fast"]),
            false,
        ),
        ("a cut log", cut, false),
    ] {
        let s = Scratch::new("true", happy_script());
        s.write_project("scratch", "true", GROUPS);
        let def = format!(
            "{STEP_DEF}\n[suite.cargo-workspace]\ncommand = \"true\"\nparser = \"tap\"\n\
             min_tests = 1\nlevel = \"unit\"\nci_jobs = [\"test (ubuntu-latest, *)\"]\n"
        );
        s.push_files(&[(".mason/mason.toml", &def)], "setup");
        let d = s.start_with(|c| c.max_concurrent = 0);
        times(&d, "cargo-workspace");
        let pid = d.project_id_by_name("scratch").unwrap();
        d.store
            .add_full_test(&mason_store::FullTestRow {
                project: "scratch".into(),
                schedule: "nightly".into(),
                commit: "tipsha".into(),
                trigger: "nightly".into(),
                started_ms: 3,
                ..Default::default()
            })
            .unwrap();
        let f = Fake::default();
        let red = JOBS.map(|j| (j, "failure"));
        finished(&f, 9, &red, &red);
        for base in [900, 950] {
            let mut logs = f.logs.lock().unwrap();
            logs.insert(base, github_log(&["t_slow"]));
            logs.insert(base + 1, github_log(&["t_slow"]));
            logs.insert(base + 2, last.clone());
        }
        let mut r = row();
        r.follow = following(9, 500);
        for at in 0..6 {
            let repo = crate::ci_schedule::repo_at("tipsha", None);
            follow(&d, pid, &spec(6), "nightly", &f, &repo, &mut r, 1_000 + at);
            if r.follow.is_empty() {
                break;
            }
        }
        let rows = d.store.full_tests("scratch", "nightly").unwrap();
        let verdict = if warned { full::GREEN } else { full::RED };
        assert_eq!(rows[0].verdict, verdict, "{what}: {}", rows[0].note);
        let tasks = d.world().unwrap().tasks.len();
        assert_eq!(tasks == 0, warned, "{what}");
    }
}

/// A post-land hold on a red test lifts once that test's recorded time puts it in the `warn`
/// group.
#[test]
fn a_post_land_hold_lifts_once_its_only_red_is_in_a_warn_group() {
    let toml = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 4\nverify = \"after\"\n\
        [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";
    let w = world_with(toml, &|_| GROUPS.to_string(), &[("checks.sh", CHECKS)]);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    // No time yet: an ordinary red.
    w.task("one", &[("x/red.t_late", "not timed yet")]);
    let held = || w.d.landing().post_land_hold(pid).is_some();
    wait_for("the post-land hold", 240, held);
    let now = mason_daemon::daemon::now_ms();
    let slow = [("t_late".to_string(), 60_000)];
    w.d.store
        .record_test_times("scratch", "integration", "local", &slow, now)
        .unwrap();
    mason_daemon::test_groups::refresh(&w.d, "scratch", "integration", &["t_late".into()]);
    wait_for("the hold to lift", 240, || !held());
}
