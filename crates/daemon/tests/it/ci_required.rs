// SPDX-License-Identifier: GPL-3.0-or-later

//! #2392: a `direct-ci` landing is verified by the configured workflow, not by whichever workflow
//! finishes first. A fast unrelated run does not land the batch; a configured workflow whose jobs
//! all skipped is "not verified" (an alert, no task blamed); the batch lands when the configured
//! workflow's job has passed. `fake-github` serves the runs from `ci-runs.json`.

use crate::support;
use crate::support::lw;
use serde_json::{json, Value};
use std::process::{Child, Command};
use support::*;

/// A `fake-github` serving the files of its folder.
struct Fake {
    dir: tempfile::TempDir,
    child: Child,
    port: u16,
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Fake {
    fn start() -> Fake {
        let dir = tempfile::tempdir().unwrap();
        let port_file = dir.path().join("port");
        let mut child = Command::new(bin("mason-adapters", "fake-github"))
            .arg(dir.path())
            .arg(&port_file)
            .spawn()
            .unwrap();
        wait_for("fake-github to listen", 60, || {
            assert!(child.try_wait().unwrap().is_none(), "fake-github ended");
            std::fs::read_to_string(&port_file).is_ok_and(|p| p.parse::<u16>().is_ok())
        });
        let port = std::fs::read_to_string(&port_file)
            .unwrap()
            .parse()
            .unwrap();
        std::fs::write(dir.path().join("token"), "ghp_required_test_token\n").unwrap();
        Fake { dir, child, port }
    }

    fn put(&self, name: &str, text: impl AsRef<[u8]>) {
        std::fs::write(self.dir.path().join(name), text).unwrap();
    }

    /// The project file's `[ci]`: the workflow `ci.yml` is the one that must run.
    fn ci_section(&self) -> String {
        format!(
            "[ci]\nkind = \"github-actions\"\napi = \"http://127.0.0.1:{}\"\nrepo = \"o/r\"\ntoken = \"file:{}\"\nworkflow = \"ci.yml\"\npoll_s = 1\ntimeout_s = 300\n",
            self.port,
            self.dir.path().join("token").display()
        )
    }

    /// How many times the candidate's runs were listed.
    fn lookups(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("requests.log"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("/actions/runs?head_sha="))
            .count()
    }
}

fn run(id: u64, file: &str) -> Value {
    json!({"id": id, "name": file, "path": format!(".github/workflows/{file}"),
           "workflow_id": id, "head_branch": "@ci", "status": "completed",
           "conclusion": "success", "event": "push",
           "html_url": format!("https://github.com/o/r/actions/runs/{id}")})
}

fn jobs(f: &Fake, id: u64, conclusion: &str) {
    f.put(
        &format!("jobs-{id}.json"),
        json!([{"id": id * 10, "name": "build", "status": "completed", "conclusion": conclusion}])
            .to_string(),
    );
}

fn world(f: &Fake) -> lw::W {
    let w = lw::world_with(
        "mode = \"direct-ci\"\nwindow = \"1s\"\n",
        &|_| f.ci_section(),
        &[],
    );
    f.put("origin-path", w.s.origin.display().to_string());
    f.put("issues.json", "[]");
    w
}

#[test]
fn a_fast_unrelated_workflow_does_not_land_the_batch_until_the_configured_one_is_green() {
    let f = Fake::start();
    let w = world(&f);
    f.put("ci-runs.json", json!([run(11, "lint.yml")]).to_string());
    let t = w.task("one", &[("x/one.txt", "1")]);
    wait_for("the landing to look at the runs", 180, || f.lookups() >= 1);
    // It has looked again, and the unrelated workflow's green still has not landed it.
    let seen = f.lookups();
    wait_for("the landing to look at the runs again", 120, || {
        f.lookups() >= seen + 3
    });
    assert!(!w.landed(t), "an unrelated workflow's green landed it");
    assert!(!w.on_main("x/one.txt"));
    // The configured workflow shows up, and its job passes.
    jobs(&f, 12, "success");
    f.put(
        "ci-runs.json",
        json!([run(11, "lint.yml"), run(12, "ci.yml")]).to_string(),
    );
    wait_for("the batch to land", 180, || w.landed(t));
    assert!(w.on_main("x/one.txt"));
}

#[test]
fn a_configured_workflow_whose_jobs_all_skipped_is_not_verified_and_raises_the_alert() {
    let f = Fake::start();
    let w = world(&f);
    jobs(&f, 12, "skipped");
    f.put("ci-runs.json", json!([run(12, "ci.yml")]).to_string());
    let t = w.task("one", &[("x/one.txt", "1")]);
    wait_for("the not-verified alert", 180, || {
        mason_daemon::attention::alerts_now(&w.d)
            .iter()
            .any(|(k, kind, text)| {
                k.contains("ci-unverified:")
                    && kind == "landing"
                    && text.contains("could not be verified")
            })
    });
    assert!(!w.landed(t), "nothing ran, and it landed");
    assert!(!w.on_main("x/one.txt"));
    assert!(w.sent_back(t).is_none(), "no task is blamed for it");
}

/// A job of a run that has not ended, or has failed after running a step.
fn job(id: u64, name: &str, conclusion: Option<&str>) -> Value {
    let status = if conclusion.is_some() {
        "completed"
    } else {
        "in_progress"
    };
    json!({"id": id, "name": name, "status": status, "conclusion": conclusion,
           "steps": [{"name": "test", "conclusion": conclusion}]})
}

fn going(id: u64, branch: &str) -> Value {
    let mut r = run(id, "ci.yml");
    r["head_branch"] = json!(branch);
    r["status"] = json!("in_progress");
    r["conclusion"] = Value::Null;
    r
}

fn cancel_log(f: &Fake) -> String {
    std::fs::read_to_string(f.dir.path().join("cancel.log")).unwrap_or_default()
}

#[test]
fn an_older_red_run_of_the_commit_on_another_ref_does_not_cancel_the_candidates_run() {
    let f = Fake::start();
    let w = world(&f);
    // The base branch's own run of the commit: a job failed, another still runs.
    f.put(
        "jobs-11.json",
        json!([
            job(110, "linux", Some("failure")),
            job(111, "windows", None)
        ])
        .to_string(),
    );
    f.put("jobs-12.json", json!([job(120, "build", None)]).to_string());
    f.put(
        "ci-runs.json",
        json!([going(12, "@ci"), going(11, "main")]).to_string(),
    );
    let t = w.task("one", &[("x/one.txt", "1")]);
    wait_for("the landing to look at the runs", 180, || f.lookups() >= 1);
    let seen = f.lookups();
    wait_for("several more looks", 120, || f.lookups() >= seen + 5);
    assert_eq!(cancel_log(&f), "", "the candidate's run was cancelled");
    assert!(!w.landed(t), "landed on an unfinished run");
    // Its own run passes; the other one is no part of the answer.
    jobs(&f, 12, "success");
    f.put(
        "ci-runs.json",
        json!([run(12, "ci.yml"), going(11, "main")]).to_string(),
    );
    // `run` says `@ci`, the candidate's ref.
    wait_for("the batch to land", 180, || w.landed(t));
    assert_eq!(cancel_log(&f), "");
}

#[test]
fn a_job_that_fails_between_two_reads_is_the_verdict_not_the_cancellation() {
    let f = Fake::start();
    let w = world(&f);
    f.put(
        "jobs-12.json",
        json!([job(120, "build", None), job(121, "windows", None)]).to_string(),
    );
    // The verdict's read sees both running; the next read sees `build` failed.
    f.put(
        "jobs-12-next.json",
        json!([
            job(120, "build", Some("failure")),
            job(121, "windows", None)
        ])
        .to_string(),
    );
    f.put("ci-runs.json", json!([going(12, "@ci")]).to_string());
    let t = w.task("one", &[("x/one.txt", "1")]);
    wait_for("the task to be sent back", 180, || w.sent_back(t).is_some());
    let why = w.sent_back(t).unwrap();
    assert!(why.contains("build"), "{why}");
    assert!(
        !why.contains("windows"),
        "a job MASON cancelled is named as failed: {why}"
    );
    assert_eq!(cancel_log(&f).trim(), "12");
}
