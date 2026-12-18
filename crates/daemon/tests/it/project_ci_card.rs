// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3061: every card of the PROJECTS view carries the base branch's CI reading, taken from
//! what the watch fetched at its poll. `ci_card` folds the runs; this checks the folded reading
//! reaches the card with the run's `html_url`, that a project with no `[ci]` says `none`, and
//! that an unchanged reading gives an equal view. No timing is asserted.

use crate::support;
use mason_adapter_api::service::{CommitRun, JobFailure};
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::ci_watch::Rules;
use mason_daemon::ci_watch::{pass, Source};
use mason_daemon::views::Ctx;
use mason_protocol::{CiStatus, ProjectsView, ViewKind};
use std::sync::Mutex;
use support::lw::*;

const CFG: &str = "window = \"600s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
const URL: &str = "https://github.com/o/r/actions/runs/";

fn view_of(w: &W) -> ProjectsView {
    let world = w.d.world().unwrap();
    match Ctx::new(&w.d, &world)
        .view(ViewKind::Projects, "", 0, "", 0, 0)
        .and_then(|v| v.body)
    {
        Some(mason_protocol::view::Body::Projects(p)) => p,
        other => panic!("no projects view: {other:?}"),
    }
}

fn with_ci() -> W {
    world_with(
        CFG,
        &|_| "[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"true\"\ncancel = \"true\"\npoll_s = 100000\ntimeout_s = 120\n".to_string(),
        &[],
    )
}

fn card(w: &W) -> CiStatus {
    view_of(w).cards.remove(0).ci.expect("a ci field")
}

/// The base branch as the host reports it: one newest push commit and its runs.
#[derive(Default)]
struct Host {
    runs: Mutex<Vec<CommitRun>>,
    infra: Mutex<bool>,
}

fn cr(wf: &str, status: &str, conc: Option<&str>, id: &str, attempt: u32) -> CommitRun {
    CommitRun {
        workflow: wf.into(),
        path: String::new(),
        event: "push".into(),
        status: status.into(),
        conclusion: conc.map(String::from),
        url: format!("{URL}{id}"),
        id: id.into(),
        attempt,
    }
}

impl Source for Host {
    fn runs(&self, _branch: &str) -> Result<Vec<ActionsRun>, String> {
        let any = !self.runs.lock().unwrap().is_empty();
        Ok(if any {
            vec![ActionsRun {
                id: 1,
                workflow: "CI".into(),
                sha: "0374173abcdef0374173abcdef0374173abcdef0".into(),
                url: format!("{URL}1"),
                created_ms: 1000,
                conclusion: Some("success".into()),
                event: "push".into(),
            }]
        } else {
            vec![]
        })
    }
    fn jobs(&self, _run: u64) -> Result<Vec<ActionsJob>, String> {
        Ok(vec![])
    }
    fn log_tail(&self, _job: u64) -> Option<String> {
        None
    }
    fn commit_runs(&self, _sha: &str) -> Result<Vec<CommitRun>, String> {
        Ok(self.runs.lock().unwrap().clone())
    }
    fn red_jobs(&self, _run: &str, wf: &str) -> Vec<JobFailure> {
        vec![JobFailure {
            workflow: wf.into(),
            job: "macos".into(),
            infra: (*self.infra.lock().unwrap()).then(|| "never got a runner".to_string()),
            log: None,
            url: None,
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

fn read(w: &W, h: &Host, runs: Vec<CommitRun>, infra: bool) -> CiStatus {
    *h.runs.lock().unwrap() = runs;
    *h.infra.lock().unwrap() = infra;
    let pid = w.d.project_id_by_name("scratch").unwrap();
    pass(&w.d, pid, &rules(), h, mason_daemon::daemon::now_ms()).unwrap();
    card(w)
}

#[test]
fn each_state_reaches_the_card_with_the_runs_url() {
    let w = with_ci();
    let h = Host::default();
    // Nothing has been read yet.
    assert_eq!(card(&w).state, "unknown");
    let c = read(&w, &h, vec![cr("CI", "completed", Some("success"), "1", 1)], false);
    assert_eq!(c.state, "green");
    assert_eq!(c.line, "CI green on 0374173");
    assert_eq!(c.url, format!("{URL}1"));
    assert_eq!(c.sha, "0374173abcdef0374173abcdef0374173abcdef0");
    let c = read(
        &w,
        &h,
        vec![
            cr("CI", "completed", Some("success"), "1", 1),
            cr("Swift", "in_progress", None, "2", 1),
        ],
        false,
    );
    assert_eq!((c.state.as_str(), c.line.as_str()), ("running", "CI running: 1 of 2 workflows"));
    let reds = vec![
        cr("CI", "completed", Some("success"), "1", 1),
        cr("Swift", "completed", Some("failure"), "2", 1),
    ];
    let c = read(&w, &h, reds.clone(), false);
    assert_eq!((c.state.as_str(), c.url.as_str()), ("red", format!("{URL}2").as_str()));
    let h1 = view_of(&w).cards[0].health.clone().unwrap();
    assert_eq!(h1.level, "error");
    // Only runner-less jobs: a rerun is due, the card is not red and health is not raised.
    let c = read(&w, &h, reds, true);
    assert_eq!(c.state, "rerunning");
    assert_ne!(view_of(&w).cards[0].health.clone().unwrap().level, "error");
    // The host has no runs at all.
    assert_eq!(read(&w, &h, vec![], false).state, "unknown");
}

#[test]
fn a_project_with_no_ci_says_none_and_an_unchanged_reading_is_the_same_view() {
    let w = world(CFG, &[]);
    let c = card(&w);
    assert_eq!((c.state.as_str(), c.url.as_str()), ("none", ""));
    let w = with_ci();
    let h = Host::default();
    read(&w, &h, vec![cr("CI", "completed", Some("success"), "1", 1)], false);
    assert_eq!(view_of(&w), view_of(&w));
}
