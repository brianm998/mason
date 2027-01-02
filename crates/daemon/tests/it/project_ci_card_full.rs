// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3324: the project card's CI also reads the newest finished full run (a
//! `workflow_dispatch` run) of the base branch. A push to the base branch runs only the fast
//! jobs, so a green push says nothing about the tests: a red full run turns the card red, and a
//! full run cancelled by a newer dispatch is passed over. No timing is asserted.

use crate::support;
use mason_adapter_api::service::{CommitRun, JobFailure};
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::ci_watch::Rules;
use mason_daemon::ci_watch::{pass, Source};
use mason_daemon::views::Ctx;
use mason_protocol::{CiStatus, ProjectsView, ViewKind};
use std::sync::Mutex;
use support::lw::*;

const CFG: &str =
    "window = \"600s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
const URL: &str = "https://github.com/o/r/actions/runs/";
const PUSH: &str = "99e4313abcdef0374173abcdef0374173abcdef0";
const FULL: &str = "a1ad6d7ace0374173abcdef0374173abcdef0374";

fn with_ci() -> W {
    world_with(
        CFG,
        &|_| {
            "[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"true\"\ncancel = \"true\"\npoll_s = 100000\ntimeout_s = 120\n".to_string()
        },
        &[],
    )
}

fn card(w: &W) -> CiStatus {
    let world = w.d.world().unwrap();
    let v = match Ctx::new(&w.d, &world)
        .view(ViewKind::Projects, "", 0, "", 0, 0)
        .and_then(|v| v.body)
    {
        Some(mason_protocol::view::Body::Projects(p)) => p,
        other => panic!("no projects view: {other:?}"),
    };
    let v: ProjectsView = v;
    v.cards.into_iter().next().unwrap().ci.expect("a ci field")
}

#[derive(Default)]
struct Host {
    runs: Mutex<Vec<ActionsRun>>,
}

fn arun(id: u64, sha: &str, at: u64, conc: Option<&str>, event: &str) -> ActionsRun {
    ActionsRun {
        id,
        workflow: if event == "push" {
            "Lint".into()
        } else {
            "CI".into()
        },
        sha: sha.into(),
        url: format!("{URL}{id}"),
        created_ms: at,
        conclusion: conc.map(String::from),
        event: event.into(),
    }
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
                status: if a.conclusion.is_some() {
                    "completed"
                } else {
                    "in_progress"
                }
                .into(),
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

fn rules() -> Rules {
    Rules {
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
    }
}

fn read(w: &W, runs: Vec<ActionsRun>) -> CiStatus {
    let h = Host::default();
    *h.runs.lock().unwrap() = runs;
    let pid = w.d.project_id_by_name("scratch").unwrap();
    pass(&w.d, pid, &rules(), &h, mason_daemon::daemon::now_ms()).unwrap();
    card(w)
}

#[test]
fn a_red_full_run_makes_the_card_red_though_the_newest_push_is_green() {
    let w = with_ci();
    let c = read(
        &w,
        vec![
            arun(2, PUSH, 3000, Some("success"), "push"),
            arun(1, FULL, 1000, Some("failure"), "workflow_dispatch"),
        ],
    );
    assert_eq!(c.state, "red");
    assert_eq!((c.full_state.as_str(), c.full_sha.as_str()), ("red", FULL));
    assert_eq!(c.full_url, format!("{URL}1"));
    assert_eq!(c.full_behind, 1);
    assert!(!c.full_running);
}

#[test]
fn a_green_full_run_and_a_green_push_read_green_with_both_commits() {
    let w = with_ci();
    let c = read(
        &w,
        vec![
            arun(2, PUSH, 3000, Some("success"), "push"),
            arun(1, FULL, 1000, Some("success"), "workflow_dispatch"),
        ],
    );
    assert_eq!(c.state, "green");
    assert_eq!(c.sha, PUSH);
    assert_eq!(
        (c.full_state.as_str(), c.full_sha.as_str()),
        ("green", FULL)
    );
    assert_eq!(c.full_since_ms, 1000);
}

#[test]
fn a_running_full_run_shows_the_last_finished_one_beside_it() {
    let w = with_ci();
    let c = read(
        &w,
        vec![
            arun(3, FULL, 4000, None, "workflow_dispatch"),
            arun(2, PUSH, 3000, Some("success"), "push"),
            arun(
                1,
                "0000000abcdef0374173abcdef0374173abcdef0",
                1000,
                Some("failure"),
                "workflow_dispatch",
            ),
        ],
    );
    assert!(c.full_running);
    assert_eq!(c.full_state, "red");
    assert_eq!(c.full_sha, "0000000abcdef0374173abcdef0374173abcdef0");
    assert_eq!(c.state, "red");
}

#[test]
fn a_full_run_cancelled_by_a_newer_dispatch_is_passed_over() {
    let w = with_ci();
    let c = read(
        &w,
        vec![
            arun(3, FULL, 4000, Some("success"), "workflow_dispatch"),
            arun(2, PUSH, 3000, Some("success"), "push"),
            arun(
                1,
                "0000000abcdef0374173abcdef0374173abcdef0",
                1000,
                Some("cancelled"),
                "workflow_dispatch",
            ),
        ],
    );
    assert_eq!(
        (c.full_state.as_str(), c.full_sha.as_str()),
        ("green", FULL)
    );
    assert_eq!(c.state, "green");
    // Only a cancelled run: nothing to show.
    let c = read(
        &w,
        vec![
            arun(2, PUSH, 3000, Some("success"), "push"),
            arun(1, FULL, 1000, Some("cancelled"), "workflow_dispatch"),
        ],
    );
    assert_eq!(c.full_state, "");
    assert_eq!(c.state, "green");
}

#[test]
fn the_card_counts_green_nights_of_the_last_seven() {
    let w = world_with(
        CFG,
        &|_| "[schedule.nightly]\nkind = \"ci\"\nworkflow = \"full.yml\"\nat = \"03:00\"\n".into(),
        &[],
    );
    assert!(card(&w).full_nights.is_empty(), "no night on record");
    let add = |trigger: &str, verdict: &str| {
        let id =
            w.d.store
                .add_full_test(&mason_store::FullTestRow {
                    project: "scratch".into(),
                    schedule: "nightly".into(),
                    commit: FULL.into(),
                    trigger: trigger.into(),
                    started_ms: 1,
                    ..Default::default()
                })
                .unwrap();
        if !verdict.is_empty() {
            w.d.store.finish_full_test(id, 2, verdict, "").unwrap();
        }
    };
    // Oldest first: the first two nights are older than the last seven.
    for v in [
        "green", "green", "red", "green", "green", "cut off", "green", "red", "green",
    ] {
        add("nightly", v);
    }
    // Neither a run somebody asked for nor one still going is a night.
    add("manual", "green");
    add("nightly", "");

    let want = "full run green on 4 of the last 7 nights";
    assert_eq!(card(&w).full_nights, vec![want.to_string()]);

    let projects = w.d.projects();
    let p = projects.values().find(|p| p.id == "scratch").unwrap();
    let spec = p
        .schedules()
        .into_iter()
        .find(|s| s.name == "nightly")
        .unwrap();
    let view = mason_daemon::ci_schedule::full_view(&w.d, p, &spec);
    assert_eq!(view["nights"], want);
    assert!(view["line"].as_str().unwrap().contains(want), "{view}");
}
