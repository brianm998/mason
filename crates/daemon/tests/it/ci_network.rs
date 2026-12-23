// SPDX-License-Identifier: GPL-3.0-or-later

//! #2598 (decision 2383): a network error on a CI read in a landing batch is tried again, and a
//! batch that still cannot read is held, not failed. A rate-limited read is waited out (#3801).
//! A refused read ends the batch as before. `fake-github` drops the connection (or answers a
//! status or a rate limit) for the reads of a ref's runs, as its file `runs-floor-fault` says;
//! the waits between network tries are zero.

use crate::support;
use crate::support::lw;
use mason_core::EventKind;
use serde_json::{json, Value};
use std::process::{Child, Command};
use std::time::Duration;
use support::*;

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
        std::fs::write(dir.path().join("token"), "ghp_network_test_token\n").unwrap();
        Fake { dir, child, port }
    }

    fn put(&self, name: &str, text: impl AsRef<[u8]>) {
        std::fs::write(self.dir.path().join(name), text).unwrap();
    }

    fn ci_section(&self) -> String {
        format!(
            "[ci]\nkind = \"github-actions\"\napi = \"http://127.0.0.1:{}\"\nrepo = \"o/r\"\ntoken = \"file:{}\"\nworkflow = \"ci.yml\"\npoll_s = 1\ntimeout_s = 300\n",
            self.port,
            self.dir.path().join("token").display()
        )
    }

    /// How many times a ref's runs were read.
    fn floor_reads(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("requests.log"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("/actions/runs?branch="))
            .count()
    }
}

fn green_run() -> Value {
    json!({"id": 12, "name": "ci.yml", "path": ".github/workflows/ci.yml",
           "workflow_id": 12, "head_branch": "@ci", "status": "completed",
           "conclusion": "success", "event": "push",
           "html_url": "https://github.com/o/r/actions/runs/12"})
}

fn world(f: &Fake) -> lw::W {
    let w = lw::world_cfg(
        "mode = \"direct-ci\"\nwindow = \"1s\"\n",
        &|_| f.ci_section(),
        &|c| {
            c.network_backoff = vec![Duration::ZERO; 3];
            c.network_probe = Duration::from_millis(200);
        },
    );
    f.put("origin-path", w.s.origin.display().to_string());
    f.put("issues.json", "[]");
    f.put(
        "jobs-12.json",
        json!([{"id": 120, "name": "build", "status": "completed", "conclusion": "success"}])
            .to_string(),
    );
    f.put("ci-runs.json", json!([green_run()]).to_string());
    w
}

fn no_step_failed(w: &lw::W, t: mason_core::TaskId) -> bool {
    !w.d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .any(|e| matches!(&e.event.kind, EventKind::StepFailed { task, .. } if *task == t))
}

#[test]
fn a_read_that_fails_on_the_network_twice_is_tried_again_and_the_batch_lands() {
    let f = Fake::start();
    f.put("runs-floor-fault", "drop:2");
    let w = world(&f);
    let t = w.task("one", &[("x/one.txt", "1")]);
    wait_for("the batch to land", 180, || w.landed(t));
    assert!(w.on_main("x/one.txt"));
    assert!(f.floor_reads() >= 3, "{}", f.floor_reads());
    assert!(w.sent_back(t).is_none());
    assert!(no_step_failed(&w, t), "a step failed for a network blip");
}

#[test]
fn a_read_that_keeps_failing_holds_the_batch_and_it_lands_when_the_network_is_back() {
    let f = Fake::start();
    f.put("runs-floor-fault", "drop:*");
    let w = world(&f);
    let t = w.task("one", &[("x/one.txt", "1")]);
    // More reads than one round of tries: it gave up, was held and looked again.
    wait_for("the retries to be used up and tried again", 180, || {
        f.floor_reads() >= 6
    });
    assert!(!w.landed(t));
    assert!(w.sent_back(t).is_none(), "a failure was charged");
    assert!(no_step_failed(&w, t), "a step failed for an outage");
    assert_eq!(state_of(&w.d, t), mason_core::State::Landing);
    f.put("runs-floor-fault", "drop:0");
    wait_for("the batch to land", 180, || w.landed(t));
    assert!(w.on_main("x/one.txt"));
    assert!(no_step_failed(&w, t));
}

#[test]
fn a_rate_limited_read_is_waited_out_and_the_batch_lands() {
    let f = Fake::start();
    f.put("runs-floor-fault", "ratelimit:2");
    let w = world(&f);
    let t = w.task("one", &[("x/one.txt", "1")]);
    wait_for("the batch to land", 180, || w.landed(t));
    assert!(w.on_main("x/one.txt"));
    assert!(f.floor_reads() >= 3, "{}", f.floor_reads());
    assert!(w.sent_back(t).is_none());
    assert!(no_step_failed(&w, t), "a step failed for a rate limit");
}

#[test]
fn a_refused_read_still_ends_the_batch_as_a_service_failure() {
    let f = Fake::start();
    f.put("runs-floor-fault", "status:401");
    let w = world(&f);
    let t = w.task("one", &[("x/one.txt", "1")]);
    wait_for("the batch to end", 180, || f.floor_reads() >= 1);
    wait_for("the failure", 180, || !no_step_failed(&w, t));
    assert!(!w.landed(t));
    // Not tried again in a round of waits (a network error would be read four times).
    assert!(f.floor_reads() < 4, "a refused read was tried again");
}
