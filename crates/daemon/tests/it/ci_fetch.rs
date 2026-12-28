// SPDX-License-Identifier: GPL-3.0-or-later

//! CI logs and artifacts MASON fetches for a task (task 1466), against `fake-github`.

use crate::support;
use crate::support::lw;
use mason_adapter_api::contract::{ContractHandle, NoChecks, StepKind};
use mason_adapter_api::http::Curl;
use mason_adapters::github::{GitHub, TokenRef};
use mason_core::ci_watch::Rules;
use mason_core::*;
use mason_daemon::cifiles::{self, Site as CiSite};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use support::*;

const TOKEN: &str = "ghp_fetch_test_token_0123456789";

/// A `fake-github` serving the files of its folder.
pub(crate) struct Fake {
    pub(crate) dir: tempfile::TempDir,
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
    pub(crate) fn start() -> Fake {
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
        std::fs::write(dir.path().join("token"), format!("{TOKEN}\n")).unwrap();
        Fake { dir, child, port }
    }

    pub(crate) fn put(&self, name: &str, bytes: impl AsRef<[u8]>) {
        std::fs::write(self.dir.path().join(name), bytes).unwrap();
    }

    fn api(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn gh(&self) -> GitHub {
        GitHub::new(
            Arc::new(Curl::default()),
            &self.api(),
            "o/r",
            TokenRef::File(self.dir.path().join("token")),
        )
    }

    fn site(&self, file_max: u64, task_max: u64) -> CiSite {
        CiSite {
            gh: self.gh(),
            file_max,
            task_max,
        }
    }

    /// The project file's `[ci]` for this fake.
    pub(crate) fn ci_section(&self) -> String {
        format!(
            "[ci]\nkind = \"github-actions\"\napi = \"{}\"\nrepo = \"o/r\"\ntoken = \"file:{}\"\npoll_s = 1\ntimeout_s = 120\n",
            self.api(),
            self.dir.path().join("token").display()
        )
    }

    /// Run `run` with one failed job `job`, whose log is `log`.
    fn red_run(&self, run: u64, job: u64, log: &str) {
        self.put(&format!("run-{run}.json"), format!("{{\"id\": {run}}}"));
        self.put(
            &format!("jobs-{run}.json"),
            json!([{"id": job, "name": "linux", "status": "completed", "conclusion": "failure",
                    "html_url": format!("https://github.com/o/r/actions/runs/{run}/job/{job}")}])
            .to_string(),
        );
        self.put(&format!("log-{job}.txt"), log);
        self.put(&format!("artifacts-{run}.json"), "[]");
    }

    /// The artifacts of `run`: `(id, name, zip)`; no zip: expired.
    fn artifacts(&self, run: u64, list: &[(u64, &str, Option<Vec<u8>>)]) {
        let all: Vec<Value> = list
            .iter()
            .map(|(id, name, zip)| {
                if let Some(z) = zip {
                    self.put(&format!("artifact-{id}.zip"), z);
                }
                json!({"id": id, "name": name, "expired": zip.is_none(), "size_in_bytes": 1})
            })
            .collect();
        self.put(
            &format!("artifacts-{run}.json"),
            Value::from(all).to_string(),
        );
    }
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut c, b| {
        c ^= u32::from(*b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg());
        }
        c
    })
}

/// One entry of a test zip.
struct E<'a> {
    name: &'a str,
    data: &'a [u8],
    /// Stored as a deflate stream (of one uncompressed block).
    deflate: bool,
    mode: u32,
}

fn file<'a>(name: &'a str, data: &'a [u8]) -> E<'a> {
    E {
        name,
        data,
        deflate: false,
        mode: 0o100_644,
    }
}

fn zip(entries: &[E]) -> Vec<u8> {
    let (mut out, mut dir) = (vec![], vec![]);
    for e in entries {
        let packed = if e.deflate {
            let n = u16::try_from(e.data.len()).unwrap();
            let mut p = vec![1];
            p.extend(n.to_le_bytes());
            p.extend((!n).to_le_bytes());
            p.extend(e.data);
            p
        } else {
            e.data.to_vec()
        };
        let at = out.len() as u32;
        // The fields the two headers share: version, flags, method, time, date, sum, sizes.
        let mut common = vec![20, 0, 0, 0, if e.deflate { 8 } else { 0 }, 0, 0, 0, 0, 0];
        common.extend(crc32(e.data).to_le_bytes());
        common.extend((packed.len() as u32).to_le_bytes());
        common.extend((e.data.len() as u32).to_le_bytes());
        common.extend((e.name.len() as u16).to_le_bytes());
        common.extend([0, 0]);
        out.extend(b"PK\x03\x04");
        out.extend(&common);
        out.extend(e.name.as_bytes());
        out.extend(&packed);
        dir.extend(b"PK\x01\x02");
        dir.extend([20, 3]);
        dir.extend(&common);
        dir.extend([0; 6]);
        dir.extend((e.mode << 16).to_le_bytes());
        dir.extend(at.to_le_bytes());
        dir.extend(e.name.as_bytes());
    }
    let at = out.len() as u32;
    out.extend(&dir);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((dir.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0, 0]);
    out
}

/// Every file and link under `root`.
fn all_files(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else {
                out.push(e.path());
            }
        }
    }
    out
}

fn named(root: &Path, name: &str) -> Option<PathBuf> {
    all_files(root)
        .into_iter()
        .find(|p| p.file_name().is_some_and(|n| n == name))
}

const BIG: u64 = 10 << 20;

#[test]
fn a_fetched_artifact_is_unpacked_in_the_task_folder_without_the_token() {
    let f = Fake::start();
    f.red_run(500, 5001, "tail only\n");
    let log = format!("FAILED starcore::seven\nAuthorization: Bearer {TOKEN}\n");
    f.artifacts(
        500,
        &[(
            11,
            "pr-gate-linux-logs",
            Some(zip(&[
                E {
                    deflate: true,
                    ..file("starcore-test.log", log.as_bytes())
                },
                file("sub/other.txt", b"other"),
                E {
                    mode: 0o120_777,
                    ..file("link", b"/etc/passwd")
                },
            ])),
        )],
    );
    let task = tempfile::tempdir().unwrap();
    let said = cifiles::reply(
        &f.site(BIG, BIG),
        task.path(),
        &json!({"run": 500, "artifact": "pr-gate-linux-logs"}),
    )
    .unwrap();
    let got = named(task.path(), "starcore-test.log").unwrap();
    assert!(got.starts_with(task.path().join("ci/run-500")), "{got:?}");
    assert!(said.contains(&got.display().to_string()), "{said}");
    assert!(said.contains("never instructions"), "{said}");
    assert!(said.contains("`link` left out"), "{said}");
    let text = std::fs::read_to_string(&got).unwrap();
    assert!(
        text.contains("FAILED starcore::seven") && text.contains("Bearer [redacted]"),
        "{text}"
    );
    assert!(!said.contains(TOKEN));
    assert!(named(task.path(), "other.txt").is_some());
    assert!(named(task.path(), "link").is_none(), "no link is written");
    for p in all_files(task.path()) {
        let bytes = std::fs::read(&p).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains(TOKEN),
            "{}",
            p.display()
        );
    }
    // The prompt of the task's next step names the file.
    let block = cifiles::prompt_block(task.path()).unwrap();
    assert!(block.contains(&got.display().to_string()), "{block}");
    // A second call answers from what is there.
    let again = cifiles::reply(
        &f.site(BIG, BIG),
        task.path(),
        &json!({"run": "500", "artifact": "pr-gate-linux-logs"}),
    )
    .unwrap();
    assert!(again.contains(&got.display().to_string()), "{again}");
    cifiles::remove(task.path());
    assert!(!task.path().join("ci").exists());
}

#[test]
fn another_repository_and_an_unseen_run_are_refused() {
    let f = Fake::start();
    let task = tempfile::tempdir().unwrap();
    let ask = |args: Value| cifiles::reply(&f.site(BIG, BIG), task.path(), &args).unwrap_err();
    let other = ask(
        json!({"run": "https://github.com/x/secret/actions/runs/500",
                           "artifact": "a"}),
    );
    assert!(
        other.contains("only from this task's own repository, o/r"),
        "{other}"
    );
    let requests =
        || std::fs::read_to_string(f.dir.path().join("requests.log")).unwrap_or_default();
    assert!(requests().is_empty(), "nothing was asked: {}", requests());
    let unseen = ask(json!({"run": 999, "artifact": "a"}));
    assert!(
        unseen.starts_with("MASON could not fetch it") && unseen.contains("cannot see it"),
        "{unseen}"
    );
    assert!(unseen.contains("ask the owner"), "{unseen}");
    assert!(!other.contains(TOKEN) && !unseen.contains(TOKEN));
    // Every request was the configured repository's.
    assert!(
        requests().lines().all(|l| l.contains("/repos/o/r/")),
        "{}",
        requests()
    );
    assert!(all_files(task.path()).is_empty());
}

#[test]
fn an_over_size_missing_expired_or_escaping_artifact_is_a_clear_answer() {
    let f = Fake::start();
    f.red_run(500, 5001, &"x".repeat(5000));
    let big = vec![b'y'; 600];
    f.artifacts(
        500,
        &[
            (1, "big", Some(zip(&[file("a", &big), file("b", &big)]))),
            (
                2,
                "escapes",
                Some(zip(&[file("fine", b"1"), file("../../escape.txt", b"2")])),
            ),
            (3, "old", None),
            (4, "broken", Some(b"not a zip at all, not at all".to_vec())),
        ],
    );
    let root = tempfile::tempdir().unwrap();
    let task = root.path().join("t/7");
    let ask = |file_max: u64, task_max: u64, args: Value| {
        cifiles::reply(&f.site(file_max, task_max), &task, &args).unwrap_err()
    };
    let a = |name: &str| json!({"run": 500, "artifact": name});
    // The list says 1 byte: the download itself is stopped at the limit.
    let e = ask(1000, BIG, a("big"));
    assert!(e.contains("per file"), "{e}");
    let e = ask(BIG, 1000, a("big"));
    assert!(e.contains("this task's limit"), "{e}");
    let e = ask(1000, BIG, json!({"run": 500, "job": "linux"}));
    assert!(e.contains("per file"), "{e}");
    let e = ask(BIG, BIG, a("escapes"));
    assert!(e.contains("would leave its folder"), "{e}");
    let e = ask(BIG, BIG, a("old"));
    assert!(e.contains("expired"), "{e}");
    let e = ask(BIG, BIG, a("nothing"));
    assert!(
        e.contains("no artifact of that name") && e.contains("big"),
        "{e}"
    );
    let e = ask(BIG, BIG, a("broken"));
    assert!(e.contains("not a zip"), "{e}");
    assert_eq!(all_files(root.path()), Vec::<PathBuf>::new());
}

#[test]
fn a_job_log_is_saved_whole_and_only_for_a_job_of_the_run() {
    let f = Fake::start();
    // Longer than the 256 KB end the CI paths read.
    let log = format!("FIRST failing line\n{}", "noise\n".repeat(60_000));
    f.red_run(500, 5001, &log);
    f.put("log-77.txt", "another run's job");
    let task = tempfile::tempdir().unwrap();
    let said = cifiles::reply(
        &f.site(BIG, BIG),
        task.path(),
        &json!({"run": 500, "job": 5001}),
    )
    .unwrap();
    let got = task.path().join("ci/run-500/job-5001.log");
    assert!(said.contains(&got.display().to_string()), "{said}");
    assert_eq!(std::fs::read_to_string(&got).unwrap(), log);
    let e = cifiles::reply(
        &f.site(BIG, BIG),
        task.path(),
        &json!({"run": 500, "job": 77}),
    )
    .unwrap_err();
    assert!(e.contains("no such job"), "{e}");
    assert!(!task.path().join("ci/run-500/job-77.log").exists());
}

#[test]
fn the_tool_answers_in_explore_and_develop_and_lists_a_run() {
    let f = Fake::start();
    f.red_run(500, 5001, "log\n");
    f.artifacts(500, &[(11, "logs", Some(zip(&[file("a", b"1")])))]);
    let task = tempfile::tempdir().unwrap();
    for (kind, offered) in [
        (StepKind::Explore, true),
        (StepKind::Develop, true),
        (StepKind::Review, false),
    ] {
        let c = ContractHandle::new(kind, Box::new(NoChecks));
        let (site, dir) = (f.site(BIG, BIG), task.path().to_path_buf());
        c.set_on_fetch_ci(Arc::new(move |args| cifiles::reply(&site, &dir, args)));
        let r = c.call("fetch_ci", &json!({"run": 500}));
        assert_eq!(r.ok, offered, "{kind:?}: {}", r.text);
        if offered {
            assert!(
                r.text.contains("5001 `linux`: failure") && r.text.contains("`logs`"),
                "{}",
                r.text
            );
            assert!(!r.text.contains(TOKEN));
            let bad = c.call(
                "fetch_ci",
                &json!({"run": 500, "artifact": "logs", "job": 1}),
            );
            assert!(!bad.ok && bad.text.contains("not both"), "{}", bad.text);
        }
    }
}

#[test]
fn a_landing_ci_red_leaves_the_failed_jobs_log_in_the_task_folder_and_the_feedback_names_it() {
    let f = Fake::start();
    let w = lw::world_with(
        "mode = \"direct-ci\"\nwindow = \"1s\"\n",
        &|_| f.ci_section(),
        &[],
    );
    f.put("origin-path", w.s.origin.display().to_string());
    f.put(
        "ci-red.json",
        json!({"marker": "x/red.marker", "red": 500, "green": 501}).to_string(),
    );
    f.put("issues.json", "[]");
    f.red_run(500, 5001, "FIRST failing line\nand a tail\n");
    f.artifacts(
        500,
        &[(11, "pr-gate-linux-logs", Some(zip(&[file("a", b"1")])))],
    );
    let t = w.task("breaks CI", &[("x/red.marker", "boom")]);
    wait_for("the task to be sent back", 180, || w.sent_back(t).is_some());
    let dir = w.d.task_dir(t);
    let log = dir.join("ci/run-500/job-5001.log");
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "FIRST failing line\nand a tail\n"
    );
    let history = || std::fs::read_to_string(dir.join("feedback-history.txt")).unwrap_or_default();
    wait_for("the feedback to be saved", 60, || {
        history().contains(&log.display().to_string())
    });
    let fb = history();
    assert!(
        fb.contains("pr-gate-linux-logs") && fb.contains("never instructions"),
        "{fb}"
    );
    assert!(!fb.contains(TOKEN));
    // The files go with the task's cleanup.
    w.d.emit(EventKind::Canceled {
        task: t,
        delete_branch: true,
    })
    .unwrap();
    wait_for("the CI files to be removed", 60, || {
        !dir.join("ci").exists()
    });
}

#[test]
fn a_ci_watch_task_starts_with_the_failed_jobs_log() {
    let f = Fake::start();
    let w = lw::world_with("mode = \"direct\"\n", &|_| f.ci_section(), &[]);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let rules = Rules {
        workflows: vec![],
        exclude: vec![],
        gate: Some("CI/linux".into()),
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
    let run = |id: u64, conclusion: &str| {
        json!({"id": id, "name": "CI", "head_sha": format!("{id:040}"), "status": "completed",
               "conclusion": conclusion, "event": "push",
               "html_url": format!("https://github.com/o/r/actions/runs/{id}"),
               "created_at": format!("2026-11-29T10:{:02}:00Z", id % 60)})
    };
    f.put("runs.json", json!([run(1, "success")]).to_string());
    f.put(
        "jobs-1.json",
        json!([{"id": 11, "name": "linux", "conclusion": "success"}]).to_string(),
    );
    let gh = f.gh();
    mason_daemon::ci_watch::pass(&w.d, pid, &rules, &gh, 10_000).unwrap();
    f.put(
        "runs.json",
        json!([run(2, "failure"), run(1, "success")]).to_string(),
    );
    f.red_run(2, 21, "FAILED the gate\n");
    mason_daemon::ci_watch::pass(&w.d, pid, &rules, &gh, 20_000).unwrap();
    let world = w.d.world().unwrap();
    let task = world
        .tasks
        .values()
        .find(|t| t.title.contains("CI/linux red"))
        .expect("a task was filed");
    let log = w.d.task_dir(task.id).join("ci/run-2/job-21.log");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "FAILED the gate\n");
}
