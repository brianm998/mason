// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3061: every card of the PROJECTS view carries the base branch's CI reading, taken from
//! what the watch fetched at its poll. `ci_card` folds the runs; this checks the folded reading
//! reaches the card with the run's `html_url`, that a project with no `[ci]` says `none`, and
//! that an unchanged reading gives an equal view. No timing is asserted.
//!
//! Task 3819: the workflows `[watch.ci] exclude` names are left off the card.

use crate::support;
use mason_adapter_api::service::{CommitRun, JobFailure};
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::ci_watch::Rules;
use mason_daemon::ci_watch::{pass, Source};
use mason_daemon::releases::ci_read::{judge_runs, Which};
use mason_daemon::views::Ctx;
use mason_protocol::{CiSetup, CiStatus, ProjectsView, ViewKind};
use mason_releases::release_run::Ci;
use std::sync::Mutex;
use support::lw::*;
use support::sh;

const CFG: &str =
    "window = \"600s\"\nmax_size = 10\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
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

pub(crate) fn with_ci() -> W {
    world_with(
        CFG,
        &|_| {
            "[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"true\"\ncancel = \"true\"\npoll_s = 100000\ntimeout_s = 120\n".to_string()
        },
        &[],
    )
}

fn card(w: &W) -> CiStatus {
    view_of(w).cards.remove(0).ci.expect("a ci field")
}

/// The base branch as the host reports it: one newest push commit and its runs.
#[derive(Default)]
pub(crate) struct Host {
    runs: Mutex<Vec<CommitRun>>,
    infra: Mutex<bool>,
    /// When not empty: the finished runs of the branch, and each commit's runs.
    listed: Mutex<Vec<ActionsRun>>,
    by_sha: Mutex<Vec<(String, Vec<CommitRun>)>>,
}

pub(crate) fn cr(wf: &str, status: &str, conc: Option<&str>, id: &str, attempt: u32) -> CommitRun {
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
        let listed = self.listed.lock().unwrap().clone();
        if !listed.is_empty() {
            return Ok(listed);
        }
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
    fn commit_runs(&self, sha: &str) -> Result<Vec<CommitRun>, String> {
        let by_sha = self.by_sha.lock().unwrap();
        if let Some((_, set)) = by_sha.iter().find(|(s, _)| s == sha) {
            return Ok(set.clone());
        }
        Ok(self.runs.lock().unwrap().clone())
    }
    fn red_jobs(&self, _run: &str, wf: &str) -> Vec<JobFailure> {
        vec![JobFailure {
            workflow: wf.into(),
            job: "macos".into(),
            infra: (*self.infra.lock().unwrap()).then(|| "never got a runner".to_string()),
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

pub(crate) fn read(w: &W, h: &Host, runs: Vec<CommitRun>, infra: bool) -> CiStatus {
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
    let c = read(
        &w,
        &h,
        vec![cr("CI", "completed", Some("success"), "1", 1)],
        false,
    );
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
    assert_eq!(
        (c.state.as_str(), c.line.as_str()),
        ("running", "CI running: 1 of 2 workflows")
    );
    let reds = vec![
        cr("CI", "completed", Some("success"), "1", 1),
        cr("Swift", "completed", Some("failure"), "2", 1),
    ];
    let c = read(&w, &h, reds.clone(), false);
    assert_eq!(
        (c.state.as_str(), c.url.as_str()),
        ("red", format!("{URL}2").as_str())
    );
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
    // The scratch remote is a folder, not GitHub.
    assert_eq!(c.setup(), CiSetup::Unavailable);
    let w = with_ci();
    assert_eq!(card(&w).setup(), CiSetup::Configured);
    let h = Host::default();
    read(
        &w,
        &h,
        vec![cr("CI", "completed", Some("success"), "1", 1)],
        false,
    );
    assert_eq!(view_of(&w), view_of(&w));
}

/// A project whose `[ci]` is `github-actions`; the address refuses every request.
fn with_github_ci(files: &[(&str, &str)]) -> W {
    world_with(
        CFG,
        &|s| {
            let token = s.root.path().join("ci-token");
            std::fs::write(&token, "t").unwrap();
            format!(
                "[ci]\nkind = \"github-actions\"\napi = \"http://127.0.0.1:1\"\nrepo = \"o/r\"\ntoken = \"file:{}\"\npoll_s = 100000\ntimeout_s = 120\n",
                token.display()
            )
        },
        files,
    )
}

#[test]
fn ci_without_the_watch_says_the_watch_is_off() {
    let c = card(&with_github_ci(&[]));
    assert_eq!(
        (c.state.as_str(), c.line.as_str()),
        (
            "unknown",
            "CI connected, but [watch.ci] is off in .mason/mason.toml"
        )
    );
    assert_eq!(c.setup(), CiSetup::WatchOff);
    let definition = format!("{}\n[watch.ci]\nenabled = true\n", support::lw::def());
    let c = card(&with_github_ci(&[(".mason/mason.toml", &definition)]));
    assert_eq!(c.setup(), CiSetup::Configured);
    assert!(!c.line.contains("is off"), "{}", c.line);
}

#[test]
fn the_setup_state_follows_the_registration_the_remote_and_an_open_session() {
    let w = world(CFG, &[]);
    let c = card(&w);
    assert_eq!((c.setup(), c.has_workflow), (CiSetup::Unavailable, false));
    // A workflow that arrives on the base is seen once the base has moved.
    w.s.push_files(
        &[(".github/workflows/ci.yml", "on: push\njobs: {}\n")],
        "add CI",
    );
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    assert!(card(&w).has_workflow);
    // Nothing fetches from GitHub here: the proxy refuses it.
    sh(
        &w.s.repo,
        &["config", "remote.origin.proxy", "http://127.0.0.1:1"],
    );
    sh(
        &w.s.repo,
        &["remote", "set-url", "origin", "https://github.com/o/r.git"],
    );
    let c = card(&w);
    assert_eq!((c.setup(), c.state.as_str()), (CiSetup::None, "none"));
    assert_eq!(c.line, "No CI configured");
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let session =
        w.d.store
            .add_owner_session_for_project(pid.0, "ci-setup", "a", "owner", 1)
            .unwrap();
    assert_eq!(card(&w).setup(), CiSetup::SettingUp);
    w.d.store
        .set_owner_session_state(session, "ended", 2)
        .unwrap();
    assert_eq!(card(&w).setup(), CiSetup::None);
}

/// A `suites` schedule's red (the macOS tests of the nightly run on this Mac) shows on the full
/// row, named; its next green takes it off.
#[test]
fn a_red_of_masons_own_full_test_shows_on_the_full_row() {
    let w = world_with(
        CFG,
        &|_| {
            "[schedule.nightly-mac]\nkind = \"suites\"\nat = \"02:00\"\nsuites = [\"alpha\"]\n"
                .into()
        },
        &[],
    );
    let run = |commit: &str, verdict: &str| {
        let id =
            w.d.store
                .add_full_test(&mason_store::FullTestRow {
                    project: "scratch".into(),
                    schedule: "nightly-mac".into(),
                    commit: commit.into(),
                    trigger: "nightly".into(),
                    started_ms: 1000,
                    ..Default::default()
                })
                .unwrap();
        w.d.store.finish_full_test(id, 2000, verdict, "").unwrap();
    };
    assert_eq!(card(&w).full_state, "");
    w.d.store
        .put_suite_red("scratch", "alpha", "aaaa", &["s1".into()], 2000)
        .unwrap();
    run("aaaa", "red");
    let c = card(&w);
    assert_eq!(
        (c.full_state.as_str(), c.full_sha.as_str()),
        ("red", "aaaa")
    );
    assert!(
        c.full_line.contains("nightly-mac") && c.full_line.contains("alpha"),
        "{}",
        c.full_line
    );
    // A run that was cut off says nothing; the next green does.
    run("bbbb", "cut off");
    assert_eq!(card(&w).full_state, "red");
    run("cccc", "green");
    assert_eq!(card(&w).full_state, "");
}

const CACHE: &str = "mason-cache";

fn without_cache() -> Rules {
    Rules {
        exclude: vec![CACHE.into()],
        ..rules()
    }
}

fn listed(id: u64, wf: &str, sha: &str, at: u64, conc: &str) -> ActionsRun {
    ActionsRun {
        id,
        workflow: wf.into(),
        sha: sha.into(),
        url: format!("{URL}{id}"),
        created_ms: at,
        conclusion: Some(conc.into()),
        event: "push".into(),
    }
}

fn look(w: &W, h: &Host) -> CiStatus {
    let pid = w.d.project_id_by_name("scratch").unwrap();
    pass(
        &w.d,
        pid,
        &without_cache(),
        h,
        mason_daemon::daemon::now_ms(),
    )
    .unwrap();
    card(w)
}

fn cache_red() -> Vec<CommitRun> {
    vec![
        cr("CI", "completed", Some("success"), "1", 1),
        cr(CACHE, "completed", Some("failure"), "2", 1),
    ]
}

#[test]
fn an_excluded_workflow_does_not_turn_the_card_red() {
    let w = with_ci();
    let h = Host::default();
    *h.runs.lock().unwrap() = cache_red();
    let c = look(&w, &h);
    assert_eq!(
        (c.state.as_str(), c.line.as_str()),
        ("green", "CI green on 0374173")
    );
    // The full run leaves it out as well.
    let mut full = listed(2, CACHE, "0374173abc", 2000, "failure");
    full.event = "workflow_dispatch".into();
    *h.listed.lock().unwrap() = vec![listed(1, "CI", "0374173abc", 1000, "success"), full];
    assert_eq!(look(&w, &h).state, "green");
}

#[test]
fn a_commit_with_only_excluded_runs_is_passed_over() {
    let w = with_ci();
    let h = Host::default();
    let cache = |id| cr(CACHE, "completed", Some("failure"), id, 1);
    *h.listed.lock().unwrap() = vec![
        listed(4, CACHE, "readme0000", 3000, "failure"),
        listed(3, CACHE, "code000000", 2000, "failure"),
        listed(1, "CI", "code000000", 2000, "success"),
    ];
    *h.by_sha.lock().unwrap() = vec![
        ("readme0000".into(), vec![cache("4")]),
        (
            "code000000".into(),
            vec![cr("CI", "completed", Some("success"), "1", 1), cache("3")],
        ),
    ];
    let c = look(&w, &h);
    assert_eq!((c.state.as_str(), c.sha.as_str()), ("green", "code000000"));
    // CI still running is CI of the commit's own, though only the cache run has finished.
    h.by_sha.lock().unwrap()[0]
        .1
        .push(cr("CI", "in_progress", None, "5", 1));
    let c = look(&w, &h);
    assert_eq!(
        (c.state.as_str(), c.sha.as_str()),
        ("running", "readme0000")
    );
}

#[test]
fn an_excluded_workflow_red_five_times_in_a_row_is_named_in_the_watch_status() {
    let definition = format!(
        "{}\n[watch.ci]\nenabled = true\nexclude = [\"{CACHE}\"]\n",
        support::lw::def()
    );
    let w = world_with(
        CFG,
        &|_| String::new(),
        &[(".mason/mason.toml", &definition)],
    );
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let h = Host::default();
    let status = |conclusions: &[&str]| {
        *h.listed.lock().unwrap() = conclusions
            .iter()
            .enumerate()
            .map(|(i, c)| listed(i as u64 + 1, CACHE, "code000000", i as u64 + 1, c))
            .collect();
        pass(
            &w.d,
            pid,
            &without_cache(),
            &h,
            mason_daemon::daemon::now_ms(),
        )
        .unwrap();
        mason_daemon::ci_watch::view(&w.d, pid)["excluded_failing"].clone()
    };
    let none = serde_json::json!([]);
    // Oldest first. Four reds after a green are not enough.
    assert_eq!(
        status(&["success", "failure", "failure", "failure", "failure"]),
        none
    );
    // A cancelled run neither counts nor breaks the row.
    assert_eq!(
        status(&[
            "failure",
            "failure",
            "failure",
            "cancelled",
            "failure",
            "failure"
        ]),
        serde_json::json!(["excluded workflow mason-cache failed on its last 5 finished runs"])
    );
    assert_eq!(
        status(&["failure", "failure", "failure", "failure", "failure", "success"]),
        none
    );
}

#[test]
fn the_release_gate_still_counts_an_excluded_workflow() {
    let w = with_ci();
    let h = Host::default();
    *h.runs.lock().unwrap() = cache_red();
    assert_eq!(look(&w, &h).state, "green");
    let gate = judge_runs(&cache_red(), &Which::default());
    assert_eq!(gate.ci, Ci::Red);
    assert!(gate.why.contains(CACHE), "{}", gate.why);
}
