// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3814: the base-branch watch reruns a CI run whose jobs never got a runner, shows it as
//! waiting and not as a red base, and after three misses says it was not tested. A fake CI host
//! counts the reruns asked for; `pass` takes the clock, so no timing is asserted.

use crate::support::lw::*;
use mason_adapter_api::service::{CommitRun, JobFailure};
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::ci_watch::Rules;
use mason_daemon::ci_watch::{pass, Source};
use mason_daemon::views::Ctx;
use mason_protocol::{CiStatus, ViewKind};
use std::sync::Mutex;

const CFG: &str =
    "window = \"5s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
const CI_TOML: &str = "[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"true\"\ncancel = \"true\"\npoll_s = 100000\ntimeout_s = 120\n";
const URL: &str = "https://github.com/o/r/actions/runs/";
const SHA: &str = "e3fd9b79aa0000000000000000000000000000ab";
const NOT_ACQUIRED: &str =
    "The job was not acquired by Runner of type hosted even after multiple attempts";
const SUPERSEDED: &str = "Canceling since a higher priority waiting request for CI exists";
const MINUTE: u64 = 60_000;

/// One run of the newest commit, with its jobs.
#[derive(Clone)]
struct Fake {
    id: u64,
    event: &'static str,
    conclusion: Option<&'static str>,
    attempt: u32,
    /// Name, conclusion and annotation of each job.
    jobs: Vec<(&'static str, &'static str, &'static str)>,
}

fn run(id: u64, event: &'static str, jobs: &[(&'static str, &'static str, &'static str)]) -> Fake {
    Fake {
        id,
        event,
        conclusion: Some("failure"),
        attempt: 1,
        jobs: jobs.to_vec(),
    }
}

fn unacquired(id: u64, event: &'static str) -> Fake {
    run(id, event, &[("macOS App", "cancelled", NOT_ACQUIRED)])
}

#[derive(Default)]
struct Host {
    runs: Mutex<Vec<Fake>>,
    asked: Mutex<Vec<u64>>,
}

impl Host {
    fn of(runs: Vec<Fake>) -> Host {
        Host {
            runs: Mutex::new(runs),
            ..Host::default()
        }
    }
    fn asked(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
    /// GitHub starts (`None`) or finishes the next attempt of every run.
    fn attempt(&self, attempt: u32, conclusion: Option<&'static str>) {
        for r in self.runs.lock().unwrap().iter_mut() {
            r.attempt = attempt;
            r.conclusion = conclusion;
        }
    }
    fn job_of(&self, job: u64) -> Option<(&'static str, &'static str, &'static str)> {
        let runs = self.runs.lock().unwrap();
        let r = runs.iter().find(|r| r.id == job / 10)?;
        r.jobs.get((job % 10) as usize).copied()
    }
}

impl Source for Host {
    fn runs(&self, _branch: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(self
            .runs
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.conclusion.is_some())
            .map(|r| ActionsRun {
                id: r.id,
                workflow: "CI".into(),
                sha: SHA.into(),
                url: format!("{URL}{}", r.id),
                created_ms: 1000 + r.id,
                conclusion: r.conclusion.map(String::from),
                event: r.event.into(),
            })
            .collect())
    }
    fn jobs(&self, run: u64) -> Result<Vec<ActionsJob>, String> {
        let runs = self.runs.lock().unwrap();
        let Some(r) = runs.iter().find(|r| r.id == run) else {
            return Ok(vec![]);
        };
        Ok(r.jobs
            .iter()
            .enumerate()
            .map(|(i, (name, c, _))| ActionsJob {
                id: run * 10 + i as u64,
                name: (*name).into(),
                conclusion: Some((*c).into()),
                status: "completed".into(),
            })
            .collect())
    }
    fn log_tail(&self, _job: u64) -> Option<String> {
        None
    }
    fn annotations(&self, job: u64) -> Option<String> {
        self.job_of(job).map(|(_, _, note)| note.to_string())
    }
    fn job_labels(&self, _run: u64, _job: u64) -> Vec<String> {
        vec!["macos-latest".into()]
    }
    fn commit_runs(&self, _sha: &str) -> Result<Vec<CommitRun>, String> {
        Ok(self
            .runs
            .lock()
            .unwrap()
            .iter()
            .map(|r| CommitRun {
                workflow: "CI".into(),
                path: ".github/workflows/ci.yml".into(),
                event: r.event.into(),
                status: if r.conclusion.is_some() {
                    "completed"
                } else {
                    "queued"
                }
                .into(),
                conclusion: r.conclusion.map(String::from),
                url: format!("{URL}{}", r.id),
                id: r.id.to_string(),
                attempt: r.attempt,
            })
            .collect())
    }
    /// As the adapter judges them: a cancelled job with no steps looks runner-less.
    fn red_jobs(&self, run: &str, wf: &str) -> Vec<JobFailure> {
        let runs = self.runs.lock().unwrap();
        runs.iter()
            .filter(|r| r.id.to_string() == run)
            .flat_map(|r| r.jobs.iter())
            .filter(|(_, c, _)| *c != "success")
            .map(|(name, c, _)| JobFailure {
                workflow: wf.into(),
                job: (*name).into(),
                infra: (*c == "cancelled").then(|| "never got a runner".to_string()),
                log: None,
                url: None,
                ..Default::default()
            })
            .collect()
    }
    fn rerun_failed(&self, run: u64) -> Result<(), String> {
        self.asked.lock().unwrap().push(run);
        Ok(())
    }
}

fn scratch() -> W {
    world_with(CFG, &|_| CI_TOML.to_string(), &[])
}

/// One poll of the watch `minutes` after `start`, then the card.
fn poll(w: &W, h: &Host, start: u64, minutes: u64) -> CiStatus {
    let rules = Rules {
        workflows: vec![],
        exclude: vec![],
        gate: None,
        agreement: 2,
        red_ticket_after_ms: 3 * 3_600_000,
        max_open_auto: 2,
        freeze_on_gate: true,
        auto_approve: false,
        auto_approve_max: 5,
        auto_revert: false,
        dry_run: true,
        max_reverts_per_day: 1,
    };
    let pid = w.d.project_id_by_name("scratch").unwrap();
    pass(&w.d, pid, &rules, h, start + minutes * MINUTE).unwrap();
    let world = w.d.world().unwrap();
    match Ctx::new(&w.d, &world)
        .view(ViewKind::Projects, "", 0, "", 0, 0)
        .and_then(|v| v.body)
    {
        Some(mason_protocol::view::Body::Projects(mut p)) => {
            p.cards.remove(0).ci.expect("a ci field")
        }
        other => panic!("no projects view: {other:?}"),
    }
}

fn now() -> u64 {
    mason_daemon::daemon::now_ms()
}

fn alerts(w: &W) -> Vec<String> {
    mason_daemon::attention::alerts_now(&w.d)
        .into_iter()
        .filter(|(key, _, _)| key.starts_with("ci-no-runner:"))
        .map(|(_, _, text)| text)
        .collect()
}

fn line(n: u32) -> String {
    format!("Waiting for a macOS runner: macOS App (rerun {n} of 3)")
}

#[test]
fn a_push_run_whose_jobs_never_got_a_runner_is_rerun_and_not_red() {
    let w = scratch();
    // GitHub calls such a run `failure` or `cancelled`.
    for conclusion in ["failure", "cancelled"] {
        let id = if conclusion == "failure" { 1 } else { 2 };
        let mut r = unacquired(id, "push");
        r.conclusion = Some(conclusion);
        let h = Host::of(vec![r]);
        let start = now();
        let c = poll(&w, &h, start, 0);
        assert_eq!((c.state.as_str(), c.line.clone()), ("rerunning", line(1)));
        assert_eq!(c.url, format!("{URL}{id}"));
        assert_eq!(*h.asked.lock().unwrap(), vec![id]);
        // The new attempt is queued: the run has left the list and still waits.
        h.attempt(2, None);
        let c = poll(&w, &h, start, 1);
        assert_eq!((c.state.as_str(), c.line.clone()), ("rerunning", line(1)));
        assert_eq!(h.asked(), 1);
    }
    assert!(w.d.store.freezes().unwrap().is_empty());
}

#[test]
fn a_full_run_whose_jobs_never_got_a_runner_is_rerun_and_not_red() {
    let w = scratch();
    let green = run(2, "push", &[("lint", "success", "")]);
    let green = Fake {
        conclusion: Some("success"),
        ..green
    };
    let h = Host::of(vec![unacquired(1, "workflow_dispatch"), green.clone()]);
    let start = now();
    let c = poll(&w, &h, start, 0);
    assert_eq!((c.state.as_str(), c.line.clone()), ("rerunning", line(1)));
    assert_eq!(c.full_state, "rerunning");
    assert_eq!(c.url, format!("{URL}1"));
    assert_eq!(*h.asked.lock().unwrap(), vec![1]);
    // Queued again: still waiting, though only the push run is listed.
    h.runs.lock().unwrap()[0].conclusion = None;
    h.runs.lock().unwrap()[0].attempt = 2;
    let c = poll(&w, &h, start, 1);
    assert_eq!(
        (c.state.as_str(), c.full_state.as_str()),
        ("rerunning", "rerunning")
    );
    assert_eq!(h.asked(), 1);
    // A passing rerun, and only that, makes it green.
    h.runs.lock().unwrap()[0].conclusion = Some("success");
    h.runs.lock().unwrap()[0].jobs = vec![("macOS App", "success", "")];
    let c = poll(&w, &h, start, 40);
    assert_eq!(
        (c.state.as_str(), c.full_state.as_str()),
        ("green", "green")
    );
}

#[test]
fn after_three_reruns_the_card_is_unknown_with_one_alert() {
    let w = scratch();
    let h = Host::of(vec![unacquired(1, "push")]);
    let start = now();
    poll(&w, &h, start, 0);
    assert_eq!(h.asked(), 1);
    for (attempt, at) in [(2, 16), (3, 32)] {
        h.attempt(attempt, Some("failure"));
        // Not before 15 minutes have passed since the last one.
        let c = poll(&w, &h, start, at - 10);
        assert_eq!(
            (c.state.as_str(), c.line.clone()),
            ("rerunning", line(attempt - 1))
        );
        assert_eq!(h.asked(), attempt as usize - 1);
        let c = poll(&w, &h, start, at);
        assert_eq!(c.line, line(attempt));
        assert_eq!(h.asked(), attempt as usize);
    }
    assert!(alerts(&w).is_empty());
    h.attempt(4, Some("failure"));
    for at in [33, 90] {
        let c = poll(&w, &h, start, at);
        assert_eq!(c.state, "unknown");
        assert_eq!(c.line, "Not tested: no runner for macOS App after 3 reruns");
    }
    assert_eq!(h.asked(), 3);
    assert_eq!(
        alerts(&w),
        vec!["scratch: Not tested: no runner for macOS App after 3 reruns".to_string()]
    );
    assert!(w.d.store.freezes().unwrap().is_empty());
}

#[test]
fn a_real_failure_beside_a_missing_runner_is_red_and_not_rerun() {
    let w = scratch();
    for other in ["failure", "timed_out"] {
        let h = Host::of(vec![run(
            1,
            "push",
            &[
                ("macOS App", "cancelled", NOT_ACQUIRED),
                ("tests", other, ""),
            ],
        )]);
        let c = poll(&w, &h, now(), 0);
        assert_eq!(
            (c.state.as_str(), c.line.as_str()),
            ("red", "CI red: CI failed")
        );
        assert_eq!(h.asked(), 0);
    }
}

#[test]
fn a_job_cancelled_by_its_concurrency_group_is_not_rerun() {
    let w = scratch();
    let job = [("macOS App", "cancelled", SUPERSEDED)];
    for event in ["push", "workflow_dispatch"] {
        let h = Host::of(vec![run(1, event, &job)]);
        let c = poll(&w, &h, now(), 0);
        assert_ne!(c.state, "rerunning", "{}", c.line);
        assert_eq!(h.asked(), 0);
    }
    let mut r = run(1, "push", &job);
    r.conclusion = Some("cancelled");
    let h = Host::of(vec![r]);
    let c = poll(&w, &h, now(), 0);
    assert_eq!(
        (c.state.as_str(), c.line.as_str()),
        ("unknown", "Not tested: CI on e3fd9b7 was cancelled")
    );
    assert_eq!(h.asked(), 0);
}

#[test]
fn a_restart_keeps_the_count_and_does_not_ask_twice() {
    let w = scratch();
    let start = now();
    let h = Host::of(vec![unacquired(1, "push")]);
    poll(&w, &h, start, 0);
    assert_eq!(h.asked(), 1);
    // Nothing is kept in memory between passes: a new host stands for a restarted daemon,
    // and GitHub still shows the first attempt long after.
    let h = Host::of(vec![unacquired(1, "push")]);
    let c = poll(&w, &h, start, 60);
    assert_eq!((c.line.clone(), h.asked()), (line(1), 0));
    h.attempt(2, Some("failure"));
    let c = poll(&w, &h, start, 61);
    assert_eq!((c.line.clone(), h.asked()), (line(2), 1));
    let saved = w.d.store.ci_watch_state("scratch").unwrap().unwrap();
    let saved = mason_daemon::ci_watch::decode(&saved);
    assert_eq!((saved.reruns[0].count, saved.reruns[0].attempt), (2, 2));
    // Someone else (a workflow of the repository) already started the next one.
    h.attempt(3, None);
    let c = poll(&w, &h, start, 90);
    assert_eq!((c.line.clone(), h.asked()), (line(2), 1));
}
