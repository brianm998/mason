// SPDX-License-Identifier: GPL-3.0-or-later

//! #2663: every live GitHub piece of a landing batch or a task has a link the owner can open:
//! the running job's page, the run's page, the Actions list of its branch before the run exists,
//! the runners page while a request waits for a pool unit. No test here waits on time.

#![cfg(unix)]

use crate::support::file_task_as;
use crate::support::lw::*;
use mason_adapter_api::service::{CiProgress, CiWorkflowJobs};
use mason_core::TrustSource;
use mason_daemon::remote::{spec_for, HoldGuard};
use mason_daemon::remote_runs::{self, Job};
use mason_protocol::CiLink;
use std::time::Duration;

const LANDING: &str = "window = \"0s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";
const REMOTE: &str =
    "[remote_runs]\nkind = \"github-actions\"\nrepo = \"o/r\"\ntoken = \"env:MASON_T2663_TOKEN\"\n";
const BASE: &str = "https://github.com/o/r";

fn record(dir: &std::path::Path, id: &str, run: Option<u64>) {
    let url = run.map_or(String::new(), |r| format!("{BASE}/actions/runs/{r}"));
    let run_id = run.map_or(String::new(), |r| r.to_string());
    std::fs::write(
        dir.join(format!("{id}.remote")),
        format!(
            "sha=abc\nref=mason/run/scratch/{id}\nrun_id={run_id}\nurl={url}\npicked_ms={}\n",
            mason_daemon::daemon::now_ms()
        ),
    )
    .unwrap();
}

fn job(name: &str, state: &str, n: u64) -> Job {
    Job {
        name: name.into(),
        state: state.into(),
        url: format!("{BASE}/actions/runs/21/job/{n}"),
        ..Default::default()
    }
}

fn spec(id: &str) -> mason_daemon::remote::RunSpec {
    spec_for(
        "scratch",
        id,
        None,
        "true",
        Duration::from_secs(60),
        &[],
        "ubuntu-latest",
        "",
    )
}

fn has(links: &[CiLink], url: &str) -> bool {
    links.iter().any(|l| l.url == url)
}

#[test]
fn a_batch_and_its_tasks_carry_the_links_of_what_runs_on_github() {
    let w = world_with(LANDING, &|_| REMOTE.into(), &[]);
    let d = &w.d;
    let _zero = file_task_as(d, "Zero", "Do nothing.", true, TrustSource::Owner, false);
    let member = file_task_as(d, "In batch", "Do a.", true, TrustSource::Owner, false);
    let stepper = file_task_as(d, "Test step", "Do b.", true, TrustSource::Owner, false);
    let waiter = file_task_as(d, "Waits", "Do c.", true, TrustSource::Owner, false);
    let logs = tempfile::tempdir().unwrap();
    let hosts = d.cfg.hosts_dir();

    let batch = d
        .store
        .add_batch("scratch", &member.0.to_string(), 1_000)
        .unwrap();
    d.store
        .set_batch(batch, "verifying", "", "", "", "", false, 2_000)
        .unwrap();
    d.landing().ci.start(batch, "mason/ci/scratch-b1-1", 2_000);

    // The batch's suite is out on GitHub with one job running: its page.
    let id = format!("b{batch}-r1-0-u-cargo-workspace");
    record(logs.path(), &id, Some(21));
    let _suite = HoldGuard::new(&hosts, &spec(&id), &id, &id, 1, logs.path(), "batch", 0);
    remote_runs::set_jobs(
        &logs.path().join(format!("{id}.remote")),
        vec![job("plan", "done", 1), job("run", "running", 2)],
    );
    // The test step of another task: two jobs running, so the run's page.
    let sid = format!("t{}r1-test0", stepper.0);
    record(logs.path(), &sid, Some(22));
    let _step = HoldGuard::new(
        &hosts,
        &spec(&sid),
        &format!("task {}", stepper.0),
        &sid,
        1,
        logs.path(),
        "test_step",
        stepper.0,
    );
    remote_runs::set_jobs(
        &logs.path().join(format!("{sid}.remote")),
        vec![job("run (1)", "running", 3), job("run (2)", "running", 4)],
    );
    // A third waits for a pool unit.
    let _wait = remote_runs::waiting(d, waiter.0, "agent check", &format!("#{}", waiter.0));

    let world = d.world().unwrap();
    let ctx = mason_daemon::views::Ctx::new(d, &world);
    let view = ctx.landing("");
    let line = view
        .batches
        .iter()
        .find(|b| b.id == batch)
        .expect("the batch");
    let suite = line
        .suites
        .iter()
        .find(|s| s.place == "GitHub")
        .expect("a suite on GitHub");
    assert_eq!(suite.url, format!("{BASE}/actions/runs/21/job/2"));
    // CI is queued: the Actions list of its ref, and a kind to label it.
    let ci = line.ci.as_ref().expect("CI");
    assert_eq!(ci.url_kind, "actions");
    assert_eq!(
        ci.url,
        format!("{BASE}/actions?query=branch%3Amason%2Fci%2Fscratch-b1-1")
    );
    assert!(
        has(&line.github_links, &suite.url),
        "{:?}",
        line.github_links
    );
    assert!(has(&line.github_links, &ci.url));
    let labels: std::collections::BTreeSet<&str> =
        line.github_links.iter().map(|l| l.label.as_str()).collect();
    assert_eq!(labels.len(), line.github_links.len(), "distinct labels");
    assert!(line
        .github_links
        .iter()
        .any(|l| l.label.starts_with("CI: ")));
    assert!(line
        .github_links
        .iter()
        .all(|l| l.url.starts_with("https://")));
    assert!(mason_daemon::github_links::batch_rule_ok(line));

    // The run is found: CI links its page.
    d.landing().ci.update(
        batch,
        &CiProgress {
            workflows: vec![CiWorkflowJobs {
                workflow: "pr-gate".into(),
                queued: 0,
                running: 1,
                passed: 0,
                failed: 0,
                running_names: vec![],
                url: format!("{BASE}/actions/runs/30"),
            }],
        },
    );
    let ctx = mason_daemon::views::Ctx::new(d, &world);
    let line = ctx
        .landing("")
        .batches
        .into_iter()
        .find(|b| b.id == batch)
        .unwrap();
    let ci = line.ci.as_ref().unwrap();
    assert_eq!(
        (ci.url_kind.as_str(), ci.url.as_str()),
        ("run", format!("{BASE}/actions/runs/30").as_str())
    );
    assert!(line
        .github_links
        .iter()
        .any(|l| l.label == "CI: pr-gate" && l.url == ci.url));
    let detail = ctx.batch_detail(batch);
    assert_eq!(detail.github_links, line.github_links);

    // The test step: the run's page (two jobs run), in the row and the sidebar.
    let run_page = format!("{BASE}/actions/runs/22");
    let row = ctx.row(world.tasks.get(&stepper).unwrap());
    assert!(
        has(&row.active_github, &run_page),
        "{:?}",
        row.active_github
    );
    let side = ctx.sidebar("");
    let in_side = side
        .sections
        .iter()
        .flat_map(|s| &s.rows)
        .find(|r| r.id == stepper.0)
        .expect("the sidebar row");
    assert!(has(&in_side.active_github, &run_page));

    // The request waiting for a unit: the runners page.
    let row = ctx.row(world.tasks.get(&waiter).unwrap());
    assert!(
        has(&row.active_github, &format!("{BASE}/actions/runners")),
        "{:?}",
        row.active_github
    );
    assert!(row.active_github[0]
        .label
        .contains("waiting for a runner unit"));
    assert!(mason_daemon::github_links::task_rule_ok(&row, true));
}

#[test]
fn a_project_not_on_github_sends_no_links() {
    let w = world(LANDING, &[]);
    let d = &w.d;
    let _zero = file_task_as(d, "Zero", "Do nothing.", true, TrustSource::Owner, false);
    let t = file_task_as(d, "Waits", "Do c.", true, TrustSource::Owner, false);
    let _wait = remote_runs::waiting(d, t.0, "agent check", &format!("#{}", t.0));
    let world = d.world().unwrap();
    let ctx = mason_daemon::views::Ctx::new(d, &world);
    let row = ctx.row(world.tasks.get(&t).unwrap());
    assert!(row.active_github.is_empty());
}

#[test]
fn the_jobs_answer_carries_each_jobs_page() {
    let tok = tempfile::tempdir().unwrap();
    let path = tok.path().join("token");
    std::fs::write(&path, "ghp_test_token\n").unwrap();
    let rec = serde_json::json!([{"method": "GET", "url": "/actions/runs/12/jobs",
        "response": {"status": 200, "body": {"total_count": 2, "jobs": [
            {"id": 7, "name": "run", "status": "in_progress",
             "html_url": "https://github.com/o/r/actions/runs/12/job/7",
             "steps": [{"name": "run", "status": "in_progress"}]},
            {"id": 8, "name": "odd", "status": "queued", "html_url": "javascript:alert(1)"}]}}}]);
    let gh = mason_adapters::github::GitHub::new(
        std::sync::Arc::new(
            mason_adapter_api::http::Recorded::from_json(&rec.to_string()).unwrap(),
        ),
        "https://api.github.com",
        "o/r",
        mason_adapters::github::TokenRef::File(path),
    );
    let jobs = gh.remote_run_jobs(12).unwrap();
    assert_eq!(
        jobs[0].html_url,
        "https://github.com/o/r/actions/runs/12/job/7"
    );
    let view = mason_daemon::remote::job_view(&jobs);
    assert_eq!(view[0].url, "https://github.com/o/r/actions/runs/12/job/7");
    // Only http(s) addresses are sent.
    assert_eq!(view[1].url, "");
}
