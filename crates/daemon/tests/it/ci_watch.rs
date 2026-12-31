// SPDX-License-Identifier: GPL-3.0-or-later

//! The base-branch CI watch (s154, decision 0149) against recorded runs of the base branch:
//! what it files, when, and how it freezes landing. The clock is a parameter of a pass, so
//! the long-red rule needs no waiting.

use crate::support;
use crate::support::lw;
use mason_adapter_api::http::{Http, Recorded, Request, Response, Transport};
use mason_adapters::github::{ActionsJob, ActionsRun, GitHub, TokenRef};
use mason_core::ci_watch::Rules;
use mason_core::*;
use mason_daemon::ci_watch::{pass, Conditional, Memory, Source};
use mason_daemon::views::Ctx;
use mason_daemon::Daemon;
use mason_protocol::{CiStatus, ViewKind};
use mason_store::TrackerItemRow;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use support::*;

/// The base branch as the host reports it, edited between passes.
#[derive(Default)]
struct Base {
    runs: Mutex<Vec<ActionsRun>>,
    jobs: Mutex<BTreeMap<u64, Vec<ActionsJob>>>,
    /// Jobs whose annotations say they hit the time limit.
    noted: Mutex<Vec<u64>>,
    /// Recorded logs by job, where a test needs more than the stock line.
    logs: Mutex<BTreeMap<u64, String>>,
}

impl Base {
    /// A run of the `CI` workflow's gate at a real commit.
    fn gate_at(&self, id: u64, sha: &str, conclusion: &str) {
        self.run(id, "CI", conclusion, &[("pr-gate", conclusion)]);
        self.runs.lock().unwrap()[0].sha = sha.to_string();
    }

    fn run(&self, id: u64, workflow: &str, conclusion: &str, jobs: &[(&str, &str)]) {
        self.runs.lock().unwrap().insert(
            0,
            ActionsRun {
                id,
                workflow: workflow.into(),
                sha: format!("{id:040}"),
                url: format!("https://github.com/o/r/actions/runs/{id}"),
                created_ms: id * 1000,
                conclusion: Some(conclusion.into()),
                event: "push".into(),
            },
        );
        self.jobs.lock().unwrap().insert(
            id,
            jobs.iter()
                .enumerate()
                .map(|(i, (n, c))| ActionsJob {
                    id: id * 10 + i as u64,
                    name: (*n).into(),
                    conclusion: Some((*c).into()),
                    status: "completed".into(),
                })
                .collect(),
        );
    }
}

impl Source for Base {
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
    fn log_tail(&self, job: u64) -> Option<String> {
        if let Some(l) = self.logs.lock().unwrap().get(&job) {
            return Some(l.clone());
        }
        Some(format!("log of job {job}\nFAILED test_x"))
    }
    fn annotations(&self, job: u64) -> Option<String> {
        let timed_out = self.noted.lock().unwrap().contains(&job);
        timed_out.then(|| "The job has exceeded the maximum execution time of 1h0m0s".into())
    }
}

fn rules() -> Rules {
    Rules {
        workflows: vec![],
        exclude: vec!["Gherkin".into()],
        gate: Some("CI/pr-gate".into()),
        agreement: 2,
        red_ticket_after_ms: 3 * 3_600_000,
        max_open_auto: 2,
        freeze_on_gate: true,
        auto_approve: false,
        auto_approve_max: 5,
        auto_revert: false,
        dry_run: true,
        max_reverts_per_day: 1,
    }
}

fn start() -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", happy_script());
    // Nothing is admitted, so a filed task stays open.
    let d = s.start_with(|c| c.max_concurrent = 0);
    let pid = d.project_id_by_name("scratch").unwrap();
    (s, d, pid)
}

fn tasks(d: &Arc<Daemon>) -> Vec<Task> {
    d.world().unwrap().tasks.values().cloned().collect()
}

fn titled(d: &Arc<Daemon>, what: &str) -> Vec<Task> {
    tasks(d)
        .into_iter()
        .filter(|t| t.title.contains(what))
        .collect()
}

fn freezes(d: &Arc<Daemon>) -> Vec<mason_store::FreezeRow> {
    d.store.freezes().unwrap()
}

#[test]
fn seeding_files_nothing_then_a_gate_red_files_urgent_and_freezes_until_green() {
    let (_s, d, pid) = start();
    let (b, r) = (Base::default(), rules());
    // A known red at the first look is the ledger, not a ticket; the first look only seeds.
    b.run(
        1,
        "CI",
        "failure",
        &[("pr-gate", "failure"), ("lint", "success")],
    );
    pass(&d, pid, &r, &b, 10_000).unwrap();
    assert!(tasks(&d).is_empty() && freezes(&d).is_empty());
    // Green, then red: the gate acts at once.
    b.run(
        2,
        "CI",
        "success",
        &[("pr-gate", "success"), ("lint", "success")],
    );
    pass(&d, pid, &r, &b, 20_000).unwrap();
    assert!(tasks(&d).is_empty());
    b.run(
        3,
        "CI",
        "failure",
        &[("pr-gate", "failure"), ("lint", "success")],
    );
    pass(&d, pid, &r, &b, 30_000).unwrap();
    let t = titled(&d, "CI/pr-gate red on main");
    assert_eq!(t.len(), 1, "{:?}", tasks(&d));
    assert_eq!(t[0].priority, Priority::Urgent);
    assert_eq!(t[0].trust, TrustSource::Owner);
    assert!(t[0].body.contains("https://github.com/o/r/actions/runs/3"));
    assert!(t[0].body.contains(&format!("{:040}", 3)));
    assert!(t[0].body.contains("FAILED test_x"), "{}", t[0].body);
    let f = freezes(&d);
    assert_eq!(f.len(), 1);
    assert_eq!(
        (f[0].source.as_str(), f[0].fix_task),
        ("ci", Some(t[0].id.0))
    );
    // The post-land tier going green does not lift it.
    assert!(!d.store.clear_freeze("scratch").unwrap());
    // Still red on the next run: no second task, still frozen.
    b.run(4, "CI", "failure", &[("pr-gate", "failure")]);
    pass(&d, pid, &r, &b, 40_000).unwrap();
    assert_eq!(titled(&d, "pr-gate").len(), 1);
    assert_eq!(freezes(&d).len(), 1);
    // Green on the base lifts it.
    b.run(5, "CI", "success", &[("pr-gate", "success")]);
    pass(&d, pid, &r, &b, 50_000).unwrap();
    assert!(freezes(&d).is_empty());
    assert_eq!(titled(&d, "pr-gate").len(), 1);
}

#[test]
fn the_gate_freeze_lifts_while_another_job_of_the_run_still_waits() {
    let (_s, d, pid) = start();
    let (b, r) = (Base::default(), rules());
    let jobs = |gate| [("pr-gate", gate), ("macos", "success")];
    b.run(1, "CI", "success", &jobs("success"));
    pass(&d, pid, &r, &b, 10_000).unwrap();
    b.run(2, "CI", "failure", &jobs("failure"));
    // A log that names no test: the red holds landing.
    b.logs.lock().unwrap().insert(20, "boom".into());
    pass(&d, pid, &r, &b, 20_000).unwrap();
    assert_eq!(freezes(&d).len(), 1);
    b.run(3, "CI", "success", &jobs("success"));
    b.runs.lock().unwrap()[0].conclusion = None;
    {
        let mut all = b.jobs.lock().unwrap();
        let macos = &mut all.get_mut(&3).unwrap()[1];
        macos.conclusion = None;
        macos.status = "queued".into();
    }
    pass(&d, pid, &r, &b, 30_000).unwrap();
    assert!(freezes(&d).is_empty());
    assert_eq!(tasks(&d).len(), 1);
}

#[test]
fn a_gate_red_with_the_freeze_off_files_and_does_not_freeze() {
    let (_s, d, pid) = start();
    let (b, mut r) = (Base::default(), rules());
    r.freeze_on_gate = false;
    b.run(1, "CI", "success", &[("pr-gate", "success")]);
    pass(&d, pid, &r, &b, 10_000).unwrap();
    b.run(2, "CI", "failure", &[("pr-gate", "failure")]);
    pass(&d, pid, &r, &b, 20_000).unwrap();
    assert_eq!(titled(&d, "pr-gate").len(), 1);
    assert!(freezes(&d).is_empty());
}

#[test]
fn a_job_red_once_files_nothing_and_red_on_two_runs_files_one_task() {
    let (_s, d, pid) = start();
    let (b, r) = (Base::default(), rules());
    b.run(
        1,
        "CI",
        "success",
        &[("lint", "success"), ("unit", "success")],
    );
    pass(&d, pid, &r, &b, 10_000).unwrap();
    b.run(
        2,
        "CI",
        "failure",
        &[("lint", "failure"), ("unit", "failure")],
    );
    pass(&d, pid, &r, &b, 20_000).unwrap();
    assert!(tasks(&d).is_empty());
    // lint recovers, unit is red again on a different run.
    b.run(
        3,
        "CI",
        "failure",
        &[("lint", "success"), ("unit", "failure")],
    );
    pass(&d, pid, &r, &b, 30_000).unwrap();
    assert!(titled(&d, "CI/lint").is_empty());
    let t = titled(&d, "CI/unit red on main");
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].priority, Priority::Normal);
    assert!(freezes(&d).is_empty());
    b.run(4, "CI", "failure", &[("unit", "failure")]);
    pass(&d, pid, &r, &b, 40_000).unwrap();
    assert_eq!(tasks(&d).len(), 1);
}

#[test]
fn infrastructure_and_excluded_workflows_file_nothing() {
    let (_s, d, pid) = start();
    let (b, r) = (Base::default(), rules());
    b.run(1, "CI", "success", &[("pr-gate", "success")]);
    b.run(2, "Gherkin", "success", &[("nightly", "success")]);
    pass(&d, pid, &r, &b, 10_000).unwrap();
    for (i, c) in ["cancelled", "timed_out", "startup_failure"]
        .iter()
        .enumerate()
    {
        b.run(10 + i as u64, "CI", "failure", &[("pr-gate", c)]);
    }
    b.run(20, "Gherkin", "failure", &[("nightly", "failure")]);
    b.run(21, "Gherkin", "failure", &[("nightly", "failure")]);
    pass(&d, pid, &r, &b, 20_000).unwrap();
    pass(&d, pid, &r, &b, 100 * 3_600_000).unwrap();
    assert!(tasks(&d).is_empty(), "{:?}", tasks(&d));
    assert!(freezes(&d).is_empty());
}

#[test]
fn a_workflow_that_fails_without_testing_is_filed_once_and_named_on_the_card() {
    let w = lw::world_with(CARD_LANDING, &|_| CARD_CI.to_string(), &[]);
    let (d, pid) = (&w.d, w.d.project_id_by_name("scratch").unwrap());
    let (b, r) = (Base::default(), rules());
    let ok = [("live", "success"), ("pack", "success")];
    b.run(1000, "Nightly", "success", &ok);
    pass(d, pid, &r, &b, mason_daemon::daemon::now_ms()).unwrap();
    let bad = [("live", "cancelled")];
    b.run(1001, "Nightly", "failure", &bad);
    pass(d, pid, &r, &b, mason_daemon::daemon::now_ms()).unwrap();
    assert!(titled(d, "without testing").is_empty());
    assert!(!card(d).line.contains("not tested"), "{}", card(d).line);
    // The count survives a restart: it is read back from the store.
    b.run(1002, "Nightly", "failure", &bad);
    pass(d, pid, &r, &b, mason_daemon::daemon::now_ms()).unwrap();
    let t = titled(d, "without testing");
    assert_eq!(t.len(), 1, "{:?}", tasks(d));
    assert_eq!(
        t[0].title,
        "Nightly ends in failure without testing: live, pack"
    );
    assert_eq!(t[0].state, State::Proposed);
    assert!(
        t[0].body.contains("- `pack`: not in the run"),
        "{}",
        t[0].body
    );
    let c = card(d);
    // The run ids are their creation times in seconds, so the streak began minutes after the epoch.
    assert!(
        c.line.contains("Nightly not tested since 1970-01-01"),
        "{}",
        c.line
    );
    assert_ne!(c.state, "red", "{}", c.line);
    let saved =
        mason_daemon::ci_watch::decode(&d.store.ci_watch_state("scratch").unwrap().unwrap());
    assert_eq!(saved.state.workflows["Nightly"].untested[0].runs, 2);
    assert_eq!(
        mason_daemon::ci_watch::decode(&mason_daemon::ci_watch::encode(&saved)),
        saved
    );
    // The streak goes on: no second task. A success clears the line.
    b.run(1003, "Nightly", "failure", &bad);
    pass(d, pid, &r, &b, mason_daemon::daemon::now_ms()).unwrap();
    assert_eq!(titled(d, "without testing").len(), 1);
    b.run(1004, "Nightly", "success", &ok);
    pass(d, pid, &r, &b, mason_daemon::daemon::now_ms()).unwrap();
    assert!(!card(d).line.contains("not tested"), "{}", card(d).line);
}

const CARD_LANDING: &str =
    "window = \"1s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
const CARD_CI: &str = "[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"true\"\ncancel = \"true\"\npoll_s = 100000\ntimeout_s = 120\n";

fn card(d: &Arc<Daemon>) -> CiStatus {
    let world = d.world().unwrap();
    match Ctx::new(d, &world)
        .view(ViewKind::Projects, "", 0, "", 0, 0)
        .and_then(|v| v.body)
    {
        Some(mason_protocol::view::Body::Projects(mut p)) => {
            p.cards.remove(0).ci.expect("a ci field")
        }
        other => panic!("no projects view: {other:?}"),
    }
}

#[test]
fn an_open_task_or_issue_naming_the_job_stops_a_second_filing() {
    let (_s, d, pid) = start();
    let (b, r) = (Base::default(), rules());
    let named = file_task(&d, "Look into CI/unit, it is flaky");
    b.run(
        1,
        "CI",
        "success",
        &[("unit", "success"), ("lint", "success")],
    );
    pass(&d, pid, &r, &b, 10_000).unwrap();
    d.store
        .put_tracker_item(&TrackerItemRow {
            project: "scratch".into(),
            number: 5,
            task: 0,
            title: "CI/lint fails".into(),
            body: String::new(),
            priority: "normal".into(),
            open: true,
            mirrored: String::new(),
            labelled: None,
        })
        .unwrap();
    for n in 2..4 {
        b.run(
            n,
            "CI",
            "failure",
            &[("unit", "failure"), ("lint", "failure")],
        );
        pass(&d, pid, &r, &b, n * 10_000).unwrap();
    }
    assert_eq!(tasks(&d).len(), 1, "only the one that was already there");
    assert_eq!(tasks(&d)[0].id, named);
}

#[test]
fn past_the_cap_a_red_is_filed_proposed() {
    let (_s, d, pid) = start();
    let (b, mut r) = (Base::default(), rules());
    r.max_open_auto = 1;
    // Two breaks: jobs that fail the same test are one, and share its ticket.
    for job in [21, 31] {
        b.logs.lock().unwrap().insert(job, "FAILED test_y".into());
    }
    b.run(
        1,
        "CI",
        "success",
        &[("pr-gate", "success"), ("unit", "success")],
    );
    pass(&d, pid, &r, &b, 10_000).unwrap();
    b.run(
        2,
        "CI",
        "failure",
        &[("pr-gate", "failure"), ("unit", "failure")],
    );
    pass(&d, pid, &r, &b, 20_000).unwrap();
    b.run(
        3,
        "CI",
        "failure",
        &[("pr-gate", "failure"), ("unit", "failure")],
    );
    pass(&d, pid, &r, &b, 30_000).unwrap();
    let gate = titled(&d, "pr-gate");
    let unit = titled(&d, "CI/unit");
    assert_eq!((gate.len(), unit.len()), (1, 1));
    assert_ne!(gate[0].state, State::Proposed);
    assert_eq!(unit[0].state, State::Proposed);
}

#[test]
fn a_long_red_is_filed_on_the_injected_clock_and_not_again_before_another_threshold() {
    let (_s, d, pid) = start();
    let (b, r) = (Base::default(), rules());
    let h = 3_600_000;
    b.run(1, "CI", "success", &[("unit", "success")]);
    pass(&d, pid, &r, &b, 0).unwrap();
    b.run(2, "CI", "failure", &[("unit", "failure")]);
    pass(&d, pid, &r, &b, 1_000).unwrap();
    pass(&d, pid, &r, &b, 2 * h).unwrap();
    assert!(tasks(&d).is_empty());
    pass(&d, pid, &r, &b, 3 * h + 2_000).unwrap();
    let t = titled(&d, "CI/unit");
    assert_eq!(t.len(), 1);
    // The ticket is closed by the owner; still red: not again until another threshold.
    d.emit(EventKind::Canceled {
        task: t[0].id,
        delete_branch: false,
    })
    .unwrap();
    pass(&d, pid, &r, &b, 4 * h).unwrap();
    assert_eq!(tasks(&d).len(), 1);
    // The same run is never filed twice, however long it stays red.
    pass(&d, pid, &r, &b, 6 * h + 3_000).unwrap();
    assert_eq!(tasks(&d).len(), 1);
}

#[test]
fn ten_passes_past_the_threshold_file_one_task_for_a_run_and_a_newer_run_files_one_more() {
    let (_s, d, pid) = start();
    let (b, r) = (Base::default(), rules());
    let h = 3_600_000;
    b.run(1, "CI", "success", &[("unit", "success")]);
    pass(&d, pid, &r, &b, 0).unwrap();
    b.run(2, "CI", "failure", &[("unit", "failure")]);
    pass(&d, pid, &r, &b, 1_000).unwrap();
    pass(&d, pid, &r, &b, 4 * h).unwrap();
    let t = titled(&d, "CI/unit");
    assert_eq!(t.len(), 1);
    // The task is over (closed); the job stays red on the same run.
    d.emit(EventKind::Canceled {
        task: t[0].id,
        delete_branch: false,
    })
    .unwrap();
    for i in 1..=10 {
        pass(&d, pid, &r, &b, 4 * h + i * 4 * h).unwrap();
    }
    assert_eq!(titled(&d, "CI/unit").len(), 1);
    // The held-back reason. This scratch project's definition has no `[watch.ci]` (the rules
    // are passed to `pass` here), so `view` reports the watch as off: read the held-back list
    // from the saved state with the same rules, as `view` does for a watching project.
    let p = d.project(pid).unwrap();
    let saved = mason_daemon::ci_watch::decode(&d.store.ci_watch_state(&p.id).unwrap().unwrap());
    let held = mason_core::ci_watch::held_back(&saved.state, &r);
    assert_eq!(held.len(), 1, "{held:?}");
    let (k, run, t) = held[0].clone();
    let text = mason_core::ci_watch::held_text(&k, run, t);
    assert!(
        text.contains("CI/unit still red on run 2") && text.contains("waiting for a newer run"),
        "{text}"
    );
    // A newer red run is new evidence: exactly one more.
    b.run(3, "CI", "failure", &[("unit", "failure")]);
    for i in 11..=20 {
        pass(&d, pid, &r, &b, 4 * h + i * 4 * h).unwrap();
    }
    assert_eq!(titled(&d, "CI/unit").len(), 2);
}

#[test]
fn a_closed_task_citing_the_run_stops_a_refile_after_the_state_is_lost() {
    let (_s, d, pid) = start();
    let (b, r) = (Base::default(), rules());
    let h = 3_600_000;
    b.run(1, "CI", "success", &[("unit", "success")]);
    pass(&d, pid, &r, &b, 0).unwrap();
    b.run(2, "CI", "failure", &[("unit", "failure")]);
    pass(&d, pid, &r, &b, 1_000).unwrap();
    pass(&d, pid, &r, &b, 4 * h).unwrap();
    let t = titled(&d, "CI/unit");
    d.emit(EventKind::Canceled {
        task: t[0].id,
        delete_branch: false,
    })
    .unwrap();
    // Forget what the watch knew of its ticket: the task itself still cites the run.
    let mut saved =
        mason_daemon::ci_watch::decode(&d.store.ci_watch_state("scratch").unwrap().unwrap());
    let js = saved
        .state
        .workflows
        .get_mut("CI")
        .unwrap()
        .jobs
        .get_mut("unit")
        .unwrap();
    js.covered = 0;
    js.ticket = None;
    d.store
        .put_ci_watch_state("scratch", &mason_daemon::ci_watch::encode(&saved), 1)
        .unwrap();
    pass(&d, pid, &r, &b, 9 * h).unwrap();
    assert_eq!(titled(&d, "CI/unit").len(), 1);
}

#[test]
fn the_state_survives_a_restart_and_shows_in_the_view() {
    let (_s, d, pid) = start();
    let (b, r) = (Base::default(), rules());
    b.run(1, "CI", "success", &[("unit", "success")]);
    pass(&d, pid, &r, &b, 10_000).unwrap();
    b.run(2, "CI", "failure", &[("unit", "failure")]);
    pass(&d, pid, &r, &b, 20_000).unwrap();
    let saved =
        mason_daemon::ci_watch::decode(&d.store.ci_watch_state("scratch").unwrap().unwrap());
    assert_eq!(saved.state.workflows["CI"].jobs["unit"].pending, vec![2]);
    assert_eq!(
        mason_daemon::ci_watch::decode(&mason_daemon::ci_watch::encode(&saved)),
        saved
    );
}

#[test]
fn it_reads_recorded_github_responses_and_follows_the_log_redirect() {
    let (s, d, pid) = start();
    let dir = tempfile::tempdir().unwrap();
    let tok = dir.path().join("token");
    std::fs::write(&tok, "ghp_recorded_test_token\n").unwrap();
    let fx = |n: &str| {
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../adapters/tests/fixtures/github")
                .join(n),
        )
        .unwrap()
    };
    let gh = |script: &str| {
        GitHub::new(
            Arc::new(Recorded::from_json(&fx(script)).unwrap()),
            "https://api.github.com",
            "o/r",
            TokenRef::File(tok.clone()),
        )
    };
    let mut r = rules();
    r.gate = Some("CI/pr-gate".into());
    pass(&d, pid, &r, &gh("base_runs_green.json"), 10_000).unwrap();
    assert!(tasks(&d).is_empty());
    pass(&d, pid, &r, &gh("base_runs_red.json"), 20_000).unwrap();
    let t = titled(&d, "CI/pr-gate red on main");
    assert_eq!(t.len(), 1);
    assert!(t[0].body.contains("FAILED test_x"), "{}", t[0].body);
    assert_eq!(freezes(&d).len(), 1);
    drop(s);
}

#[test]
fn a_shard_that_fails_once_then_times_out_is_filed_once_and_cleared_by_a_green() {
    let (_s, d, pid) = start();
    let (b, r) = (Base::default(), rules());
    let p = d.project(pid).unwrap();
    let shard = "exit-scripts (ubuntu-latest, 1)";
    b.run(1, "CI", "success", &[(shard, "success")]);
    pass(&d, pid, &r, &b, 10_000).unwrap();
    b.run(2, "CI", "failure", &[(shard, "failure")]);
    pass(&d, pid, &r, &b, 20_000).unwrap();
    // The host reports a timed-out job as `cancelled` inside a run that finished `failure`.
    for (i, id) in [3u64, 4, 5].into_iter().enumerate() {
        b.run(id, "CI", "failure", &[(shard, "cancelled")]);
        b.noted.lock().unwrap().push(id * 10);
        pass(&d, pid, &r, &b, 30_000 + i as u64).unwrap();
        let saved =
            mason_daemon::ci_watch::decode(&d.store.ci_watch_state(&p.id).unwrap().unwrap());
        let t = mason_core::ci_watch::timeouts(&saved.state, &r);
        assert_eq!(t[0].1, i + 1, "the status shows the timeout count");
        assert_eq!(
            titled(&d, "exceeds its time limit").len(),
            usize::from(i >= 1)
        );
    }
    let t = titled(&d, "exceeds its time limit");
    assert_eq!(t.len(), 1, "{:?}", tasks(&d));
    assert!(t[0]
        .title
        .contains(&format!("CI/{shard} exceeds its time limit on main")));
    assert!(t[0].body.contains("maximum execution time of 1h0m0s"));
    // A run superseded by a newer push (run `cancelled`) says nothing.
    b.run(6, "CI", "cancelled", &[(shard, "cancelled")]);
    b.noted.lock().unwrap().push(60);
    pass(&d, pid, &r, &b, 40_000).unwrap();
    // A green clears the line.
    b.run(7, "CI", "success", &[(shard, "success")]);
    pass(&d, pid, &r, &b, 50_000).unwrap();
    let saved = mason_daemon::ci_watch::decode(&d.store.ci_watch_state(&p.id).unwrap().unwrap());
    assert!(mason_core::ci_watch::timeouts(&saved.state, &r).is_empty());
    assert_eq!(titled(&d, "exceeds its time limit").len(), 1);
}

#[test]
fn saved_state_keyed_by_a_commit_message_is_dropped_and_rebuilt_under_the_workflow_name() {
    use mason_core::ci_watch::{JobState, WorkflowState};
    use mason_daemon::ci_watch::{migrate_keys, Saved};
    let ws = |last_run| {
        let mut w = WorkflowState {
            last_run,
            ..Default::default()
        };
        w.jobs.insert("windows".into(), JobState::default());
        w
    };
    let mut saved = Saved::default();
    saved.state.workflows.insert("CI".into(), ws(5));
    saved
        .state
        .workflows
        .insert("fix the thing\n\nlong body".into(), ws(1));
    saved.state.workflows.insert("fix it".into(), ws(7));
    let run = |id, workflow: &str| ActionsRun {
        id,
        workflow: workflow.into(),
        sha: String::new(),
        url: String::new(),
        created_ms: 0,
        conclusion: Some("failure".into()),
        event: "push".into(),
    };
    let dropped = migrate_keys(&mut saved, &[run(7, "CI"), run(5, "CI")]);
    assert_eq!(dropped.len(), 2);
    assert_eq!(saved.state.workflows.keys().collect::<Vec<_>>(), vec!["CI"]);
}

// ---- the batch that turned the base red (decision 1401) ------------------------------------

/// The batch tier does not run `integration`, so a change that breaks it lands.
const REVERT_LANDING: &str =
    "window = \"2s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"smoke\"]\n";

struct Broken {
    w: lw::W,
    pid: ProjectId,
    base: Base,
    tasks: Vec<TaskId>,
}

fn tip(w: &lw::W) -> String {
    sh(&w.s.origin, &["rev-parse", "main"]).trim().to_string()
}

/// The base is seen green, `before` runs, then one batch of two tasks lands, one of which
/// breaks `integration`.
fn broken(before: impl FnOnce(&lw::W)) -> Broken {
    let w = lw::world_ci_job(REVERT_LANDING);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let base = Base::default();
    base.gate_at(1, &tip(&w), "success");
    pass(&w.d, pid, &reverting(true), &base, 10_000).unwrap();
    before(&w);
    let tasks = vec![
        w.task("innocent", &[("x/one.txt", "1")]),
        w.task("breaks it", &[("x/red.integration", "boom")]),
    ];
    wait_for("the batch to land and be cleaned up", 180, || {
        tasks.iter().all(|t| {
            w.landed(*t)
                && !mason_landing::git::branch_exists(&w.s.repo, &format!("mason/scratch/t{}", t.0))
        }) && w
            .d
            .store
            .batches(Some("scratch"), 10)
            .unwrap()
            .iter()
            .any(|b| b.phase == "landed" && !b.base_tip.is_empty())
    });
    assert_eq!(w.d.store.batches(Some("scratch"), 10).unwrap().len(), 1);
    Broken {
        w,
        pid,
        base,
        tasks,
    }
}

fn reverting(dry_run: bool) -> Rules {
    Rules {
        auto_revert: true,
        dry_run,
        ..rules()
    }
}

impl Broken {
    /// The base's CI goes red at the tip; one pass, and the check it starts runs to its end.
    fn red(&self, r: &Rules) {
        self.base.gate_at(2, &tip(&self.w), "failure");
        pass(&self.w.d, self.pid, r, &self.base, 20_000).unwrap();
        wait_for("the revert check", 180, || {
            !self.w.d.landing().reverting(self.pid)
        });
    }

    fn untouched(&self, tip_before: &str) {
        assert_eq!(tip(&self.w), tip_before);
        assert!(self.tasks.iter().all(|t| self.w.landed(*t)));
    }
}

#[test]
fn a_dry_run_logs_the_revert_it_would_make_and_changes_nothing() {
    let b = broken(|_| {});
    let before = tip(&b.w);
    b.red(&reverting(true));
    let rows = b.w.d.store.reverts("scratch").unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let batch = b.w.d.store.batches(Some("scratch"), 10).unwrap()[0].id;
    assert_eq!(
        (rows[0].batch, rows[0].action.as_str()),
        (batch, "dry-run"),
        "{rows:?}"
    );
    assert!(rows[0].revert.is_empty());
    assert!(
        rows[0]
            .detail
            .contains(&format!("would revert batch #{batch}"))
            && rows[0].detail.contains("integration"),
        "{}",
        rows[0].detail
    );
    b.untouched(&before);
    // Logged once.
    pass(&b.w.d, b.pid, &reverting(true), &b.base, 30_000).unwrap();
    assert!(!b.w.d.landing().reverting(b.pid));
    assert_eq!(b.w.d.store.reverts("scratch").unwrap(), rows);
}

#[test]
fn the_batch_that_turned_the_base_red_is_reverted_and_its_tasks_go_back() {
    let b = broken(|_| {});
    let batch = b.w.d.store.batches(Some("scratch"), 10).unwrap()[0].clone();
    let red = tip(&b.w);
    assert!(b.w.on_main("x/red.integration"));
    b.red(&reverting(false));
    let rows = b.w.d.store.reverts("scratch").unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].action, "reverted", "{rows:?}");
    // The revert is on the base, a fast-forward of the red tip, with the tree from before.
    assert_eq!(tip(&b.w), rows[0].revert);
    sh(
        &b.w.s.origin,
        &["merge-base", "--is-ancestor", &red, &rows[0].revert],
    );
    assert!(!b.w.on_main("x/red.integration") && !b.w.on_main("x/one.txt"));
    assert_eq!(
        sh(&b.w.s.origin, &["rev-parse", "main^{tree}"]),
        sh(
            &b.w.s.origin,
            &["rev-parse", &format!("{}^{{tree}}", batch.base_tip)]
        )
    );
    // Both tasks left landed, each with the red, and each branch carries its own change again.
    let events = b.w.d.store.read_since(0, 100_000).unwrap();
    for t in &b.tasks {
        assert!(
            events.iter().any(|e| matches!(&e.event.kind,
                EventKind::Reopened { task, reason, .. }
                    if task == t && reason.contains("CI/pr-gate") && reason.contains("integration"))),
            "#{} was not reopened",
            t.0
        );
        assert!(!b.w.landed(*t));
        // The history stays when the developing step has taken the feedback up.
        let fb = std::fs::read_to_string(b.w.d.task_dir(*t).join("feedback-history.txt")).unwrap();
        assert!(
            fb.contains("reverted") && fb.contains(&rows[0].revert),
            "{fb}"
        );
    }
    let has = |t: TaskId, file: &str| {
        mason_landing::git::ok(
            &b.w.s.repo,
            &["cat-file", "-e", &format!("mason/scratch/t{}:{file}", t.0)],
        )
    };
    assert!(has(b.tasks[0], "x/one.txt") && !has(b.tasks[0], "x/red.integration"));
    assert!(has(b.tasks[1], "x/red.integration") && !has(b.tasks[1], "x/one.txt"));
    // The freeze is lifted and the next look, with the base still red, does not set it again.
    assert!(freezes(&b.w.d).is_empty());
    pass(&b.w.d, b.pid, &reverting(false), &b.base, 30_000).unwrap();
    assert!(freezes(&b.w.d).is_empty());
    assert!(!b.w.d.landing().reverting(b.pid));
}

#[test]
fn a_base_that_was_red_before_the_batch_leaves_it_alone() {
    // A commit from outside the pipeline broke the suite before the batch landed.
    let b = broken(|w| {
        w.s.push_files(&[("y/red.integration", "boom")], "pushed by hand");
    });
    let before = tip(&b.w);
    b.red(&reverting(false));
    let batch = b.w.d.store.batches(Some("scratch"), 10).unwrap()[0].id;
    let data = b.w.d.cfg.task_dir(0);
    let logs = data
        .parent()
        .unwrap()
        .join("batches")
        .join(batch.to_string());
    assert!(
        std::fs::read_dir(&logs)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains("-parent")),
        "the parent was run"
    );
    assert!(b.w.d.store.reverts("scratch").unwrap().is_empty());
    b.untouched(&before);
}

#[test]
fn a_change_the_owner_was_asked_about_is_not_reverted() {
    let b = broken(|_| {});
    let t = b.tasks[1].0;
    b.w.d
        .store
        .put_hold(t, "h1", "hash", "a trust file", 1)
        .unwrap();
    b.w.d.store.approve_hold(t, "owner", 2).unwrap();
    let before = tip(&b.w);
    b.red(&reverting(false));
    assert!(b.w.d.store.reverts("scratch").unwrap().is_empty());
    b.untouched(&before);
}

const SWIFT: &str = "StarCore/Sources/StarCore/HorizonSubmissionUploader.swift";

fn swift_log(prefix: &str, line: u32) -> String {
    format!(
        "2026-11-30T07:01:02.1234567Z {prefix}{SWIFT}:{line}:17: error: 'UUID' is ambiguous for type lookup in this context\n##[error]Process completed with exit code 1.\n"
    )
}

#[test]
fn three_jobs_of_two_workflows_on_one_compile_error_are_one_task_and_a_fourth_adds_none() {
    let (_s, d, pid) = start();
    let (b, mut r) = (Base::default(), rules());
    r.agreement = 1;
    r.exclude = vec![];
    b.run(
        1,
        "CLI Build",
        "success",
        &[("build", "success"), ("lint", "success")],
    );
    b.run(2, "Gherkin", "success", &[("desktop", "success")]);
    pass(&d, pid, &r, &b, 10_000).unwrap();
    b.run(
        3,
        "CLI Build",
        "failure",
        &[("build", "failure"), ("lint", "failure")],
    );
    b.run(4, "Gherkin", "failure", &[("desktop", "failure")]);
    {
        let mut l = b.logs.lock().unwrap();
        l.insert(30, swift_log("/Users/runner/work/star/star/", 12));
        l.insert(31, swift_log("/Users/runner/work/star/star/", 12));
        l.insert(40, swift_log("/home/runner/work/star/star/", 15));
    }
    pass(&d, pid, &r, &b, 20_000).unwrap();
    let all = tasks(&d);
    assert_eq!(all.len(), 1, "{all:#?}");
    for k in ["CLI Build/build", "same run: lint", "Gherkin/desktop"] {
        assert!(
            all[0].title.contains(k) || all[0].body.contains(k),
            "{k} not named in {}",
            all[0].body
        );
    }
    // A fourth job red on the same error in a later pass attaches to it.
    b.run(
        5,
        "CLI Build",
        "failure",
        &[
            ("build", "failure"),
            ("lint", "failure"),
            ("extra", "failure"),
        ],
    );
    b.logs
        .lock()
        .unwrap()
        .insert(52, swift_log("/Users/runner/work/star/star/", 99));
    pass(&d, pid, &r, &b, 30_000).unwrap();
    let all = tasks(&d);
    assert_eq!(all.len(), 1, "{all:#?}");
    assert!(all[0].body.contains("CLI Build/extra"), "{}", all[0].body);
}

/// The runs and jobs of a red base branch, each with an ETag, and 304 when asked with it.
#[derive(Default)]
struct EtagHost {
    /// Path, whether it was conditional, and whether the answer was charged (not a 304).
    asked: Mutex<Vec<(String, bool, bool)>>,
}

impl Http for EtagHost {
    fn send(&self, r: &Request) -> Result<Response, Transport> {
        let path = r.url.split("/repos/o/r").nth(1).unwrap_or_default();
        let body = if path.starts_with("/actions/runs?branch=") || path.contains("head_sha=") {
            json!({"workflow_runs": [{"id": 2, "name": "CI", "workflow_id": 7, "head_sha": "a".repeat(40),
                "status": "completed", "conclusion": "failure", "event": "push",
                "html_url": "https://github.com/o/r/actions/runs/2",
                "created_at": "2026-11-29T10:02:00Z"}]})
        } else if path.starts_with("/actions/runs/2/jobs") {
            json!({"jobs": [{"id": 21, "name": "pr-gate", "status": "completed",
                "conclusion": "success"}]})
        } else {
            json!({"workflows": [{"id": 7, "name": "CI"}]})
        };
        let etag = format!("\"{}\"", body.to_string().len());
        let asked = r.headers.iter().find(|(k, _)| k == "If-None-Match");
        let same = asked.is_some_and(|(_, v)| *v == etag);
        self.asked
            .lock()
            .unwrap()
            .push((path.to_string(), asked.is_some(), !same));
        Ok(Response {
            status: if same { 304 } else { 200 },
            headers: vec![("etag".into(), etag)],
            body: if same {
                String::new()
            } else {
                body.to_string()
            },
        })
    }
}

#[test]
fn a_second_identical_pass_asks_conditionally_and_decides_the_same() {
    let (_s, d, pid) = start();
    let p = d.project(pid).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let tok = dir.path().join("token");
    std::fs::write(&tok, "ghp_recorded_test_token\n").unwrap();
    let host = Arc::new(EtagHost::default());
    let memory = Arc::new(Memory::default());
    let look = |now: u64| {
        // A new client each pass, as the watch's loop makes.
        let http = Conditional {
            inner: host.clone(),
            memory: memory.clone(),
        };
        let gh = GitHub::new(
            Arc::new(http),
            "https://api.github.com",
            "o/r",
            TokenRef::File(tok.clone()),
        );
        pass(&d, pid, &rules(), &gh, now).unwrap();
        let saved =
            mason_daemon::ci_watch::decode(&d.store.ci_watch_state(&p.id).unwrap().unwrap());
        let asked = std::mem::take(&mut *host.asked.lock().unwrap());
        (saved, asked)
    };
    // The first pass seeds the state; the second is the normal one.
    look(10_000);
    let (first, asked_first) = look(20_000);
    let (second, asked) = look(30_000);
    // The base's runs, the workflows' names, the newest commit's runs, its red run's jobs.
    assert_eq!(asked.len(), 4, "{asked:?}");
    assert!(
        asked.iter().all(|(_, cond, charged)| *cond && !*charged),
        "{asked:?}"
    );
    assert_eq!(asked.len(), asked_first.len(), "{asked_first:?} {asked:?}");
    assert_eq!(second.state, first.state);
    assert_eq!(second.latest, first.latest);
    let card = |s: &mason_daemon::ci_watch::Saved| {
        let c = s.card.clone().unwrap();
        (c.state, c.line, c.sha)
    };
    assert_eq!(card(&second), card(&first));
}
