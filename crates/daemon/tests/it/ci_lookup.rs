// SPDX-License-Identifier: GPL-3.0-or-later

//! `fetch_ci` finds runs by commit, branch, workflow and job (task 2510), and the batch-red
//! reasons carry run and job links, against `fake-github`.

use crate::support::*;
use mason_adapter_api::contract::validate;
use mason_adapter_api::http::Curl;
use mason_adapters::github::{GitHub, TokenRef};
use mason_daemon::cifiles::{self, RedJob, Site as CiSite};
use mason_daemon::landing::{base_reading, env_build_reason, red_links};
use serde_json::{json, Value};
use std::process::{Child, Command};
use std::sync::Arc;

const SHA_A: &str = "9f7364ab28c0ffee0123456789abcdef01234567";
const SHA_B: &str = "1111111111111111111111111111111111111111";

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
        std::fs::write(dir.path().join("token"), "ghp_lookup_token_0123456789\n").unwrap();
        Fake { dir, child, port }
    }

    fn put(&self, name: &str, bytes: impl AsRef<[u8]>) {
        std::fs::write(self.dir.path().join(name), bytes).unwrap();
    }

    fn site(&self) -> CiSite {
        CiSite {
            gh: GitHub::new(
                Arc::new(Curl::default()),
                &format!("http://127.0.0.1:{}", self.port),
                "o/r",
                TokenRef::File(self.dir.path().join("token")),
            ),
            file_max: 10 << 20,
            task_max: 10 << 20,
        }
    }

    /// The runs the repository lists, and the jobs of each.
    fn runs(&self, runs: Value, jobs: &[(u64, Value)]) {
        self.put("runs.json", runs.to_string());
        for (run, j) in jobs {
            self.put(&format!("jobs-{run}.json"), j.to_string());
            self.put(&format!("run-{run}.json"), json!({"id": run}).to_string());
            self.put(&format!("artifacts-{run}.json"), "[]");
        }
    }
}

fn run(id: u64, sha: &str, branch: &str, wf: &str, conclusion: &str) -> Value {
    json!({"id": id, "name": wf, "path": format!(".github/workflows/{}.yml", wf.to_lowercase()),
           "head_sha": sha, "head_branch": branch, "status": "completed",
           "conclusion": conclusion,
           "html_url": format!("https://github.com/o/r/actions/runs/{id}"),
           "repository": {"full_name": "o/r"}})
}

fn job(id: u64, name: &str, conclusion: &str) -> Value {
    json!({"id": id, "name": name, "status": "completed", "conclusion": conclusion})
}

fn ask(f: &Fake, args: Value) -> Result<String, String> {
    let task = tempfile::tempdir().unwrap();
    cifiles::reply(&f.site(), task.path(), &args)
}

#[test]
fn a_commit_and_a_job_find_the_run_and_the_job_id() {
    let f = Fake::start();
    f.runs(
        json!([
            run(300, SHA_A, "develop", "CI", "success"),
            run(200, SHA_A, "mason/ci/star-b1433-3", "CI", "failure"),
            run(100, SHA_B, "develop", "CI", "success")
        ]),
        &[
            (
                300,
                json!([job(3001, "Desktop unit tests (ubuntu-24.04)", "success")]),
            ),
            (
                200,
                json!([job(2001, "Desktop unit tests (ubuntu-24.04)", "failure")]),
            ),
            (
                100,
                json!([job(1001, "Desktop unit tests (ubuntu-24.04)", "success")]),
            ),
        ],
    );
    // A short commit and part of the job's name.
    let said = ask(
        &f,
        json!({"commit": "9f7364ab28", "job": "Desktop unit tests"}),
    )
    .unwrap();
    assert!(
        said.contains("run 300") && said.contains("run 200"),
        "{said}"
    );
    assert!(!said.contains("run 100"), "{said}");
    assert!(
        said.contains("job 2001") && said.contains("failure"),
        "{said}"
    );
    assert!(said.contains("mason/ci/star-b1433-3"), "{said}");
    // The newest first.
    assert!(said.find("run 300") < said.find("run 200"), "{said}");
    // The next call can fetch the job's log by what the lookup said.
    f.put("log-2001.txt", "the log\n");
    let task = tempfile::tempdir().unwrap();
    let number_after = |what: &str| -> u64 {
        let at = said.find("run 200").unwrap();
        let rest = &said[at..];
        let from = rest.find(what).unwrap() + what.len();
        rest[from..]
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    let (run_no, job_no) = (number_after("run "), number_after("job "));
    let got = cifiles::reply(
        &f.site(),
        task.path(),
        &json!({"run": run_no, "job": job_no}),
    )
    .unwrap();
    assert!(got.contains("Fetched from run 200"), "{got}");
}

#[test]
fn a_branch_alone_finds_its_newest_runs_and_a_workflow_narrows_them() {
    let f = Fake::start();
    let mut all = vec![];
    for n in 1..=15u64 {
        all.push(run(n, SHA_A, "develop", "CI", "success"));
    }
    all.push(run(50, SHA_B, "develop", "Nightly", "failure"));
    all.push(run(60, SHA_B, "other", "CI", "success"));
    f.runs(json!(all), &[]);
    // The fake answers a workflow file's runs from its own list.
    f.put("wf-runs.json", json!(all).to_string());
    let said = ask(&f, json!({"branch": "develop"})).unwrap();
    assert_eq!(said.matches("\n- run ").count(), 12, "{said}");
    assert!(
        said.contains("run 50") && !said.contains("run 60"),
        "{said}"
    );
    let said = ask(&f, json!({"branch": "develop", "workflow": "nightly.yml"})).unwrap();
    assert_eq!(said.matches("\n- run ").count(), 1, "{said}");
    assert!(said.contains("run 50"), "{said}");
    let said = ask(&f, json!({"branch": "develop", "workflow": "Nightly"})).unwrap();
    assert!(said.contains("run 50"), "{said}");
}

#[test]
fn a_lookup_without_any_filter_is_refused_and_one_that_finds_nothing_says_what_was_searched() {
    let f = Fake::start();
    f.runs(json!([run(1, SHA_A, "develop", "CI", "success")]), &[]);
    let why = ask(&f, json!({})).unwrap_err();
    assert!(why.contains("at least one of"), "{why}");
    let said = ask(&f, json!({"branch": "nope"})).unwrap();
    assert!(
        said.contains("Nothing was found") && said.contains("branch `nope`"),
        "{said}"
    );
    let why = ask(&f, json!({"commit": "xyz"})).unwrap_err();
    assert!(why.contains("SHA"), "{why}");
}

#[test]
fn a_run_of_another_repository_is_never_listed() {
    let f = Fake::start();
    let mut foreign = run(7, SHA_A, "develop", "CI", "success");
    foreign["repository"] = json!({"full_name": "x/other"});
    let mut by_url = run(8, SHA_A, "develop", "CI", "success");
    by_url["html_url"] = json!("https://github.com/x/other/actions/runs/8");
    f.runs(
        json!([foreign, by_url, run(9, SHA_A, "develop", "CI", "success")]),
        &[],
    );
    let said = ask(&f, json!({"commit": SHA_A})).unwrap();
    assert!(
        said.contains("run 9") && !said.contains("run 7") && !said.contains("run 8"),
        "{said}"
    );
}

#[test]
fn the_schema_takes_lookup_fields_and_prefers_a_run() {
    assert!(validate(
        "fetch_ci",
        &json!({"commit": "9f7364ab28", "job": "pr-gate"})
    )
    .is_ok());
    assert!(validate("fetch_ci", &json!({"branch": "develop"})).is_ok());
    assert!(validate("fetch_ci", &json!({"workflow": "ci.yml"})).is_ok());
    assert!(validate("fetch_ci", &json!({"run": 5})).is_ok());
    // `run` is used and the lookup fields are ignored.
    assert!(validate("fetch_ci", &json!({"run": 5, "commit": "abcd"})).is_ok());
    let e = validate("fetch_ci", &json!({})).unwrap_err().join(" ");
    assert!(e.contains("at least one of"), "{e}");
    assert!(validate("fetch_ci", &json!({"commit": "abcd", "artifact": "a"})).is_err());
    assert!(validate("fetch_ci", &json!({"commit": 5})).is_err());
}

#[test]
fn the_env_build_reason_carries_each_failed_jobs_run_and_job() {
    let pages = [
        RedJob {
            label: "CI/Desktop unit tests".into(),
            run: 48798194288,
            job: 150029031390,
        },
        RedJob {
            label: "CI/Android".into(),
            run: 48798194288,
            job: 150029031391,
        },
    ];
    let links = red_links(Some("o/r"), &pages);
    let why = env_build_reason(1433, &["CI/Desktop unit tests".into()], None, &links);
    for want in [
        "https://github.com/o/r/actions/runs/48798194288/job/150029031390",
        "run 48798194288, job 150029031390",
        "run 48798194288, job 150029031391",
        "the base could not be checked",
    ] {
        assert!(why.contains(want), "{want} in {why}");
    }
    assert_eq!(red_links(Some("o/r"), &[]), "");
    assert!(env_build_reason(1, &[], Some(true), "").contains("the base shows the same failure"));
}

#[test]
fn a_base_run_that_gave_no_answer_is_not_the_same_red() {
    assert_eq!(base_reading(true, false), Some(false));
    assert_eq!(base_reading(false, true), None);
    assert_eq!(base_reading(false, false), Some(true));
}
