// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 5066: a rerun that MASON itself cancelled says nothing about the change and is not the
//! runner's fault: the verdict names what the batch's earlier red run failed. `fake-github`
//! serves one run of `ci.yml`: a job fails early, MASON cancels the run, and the rerun of the
//! same commit reads only a cancelled job. No timing is asserted.

use crate::support;
use crate::support::lw;
use serde_json::json;
use std::process::{Child, Command};
use support::*;

struct Fake {
    dir: tempfile::TempDir,
    child: Child,
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Fake {
    fn put(&self, name: &str, text: impl AsRef<[u8]>) {
        std::fs::write(self.dir.path().join(name), text).unwrap();
    }
}

#[test]
fn a_cancelled_rerun_keeps_the_earlier_runs_failing_tests() {
    let dir = tempfile::tempdir().unwrap();
    let port_file = dir.path().join("port");
    let child = Command::new(bin("mason-adapters", "fake-github"))
        .arg(dir.path())
        .arg(&port_file)
        .spawn()
        .unwrap();
    let f = Fake { dir, child };
    wait_for("fake-github to listen", 60, || {
        std::fs::read_to_string(&port_file).is_ok_and(|p| p.parse::<u16>().is_ok())
    });
    let port = std::fs::read_to_string(&port_file).unwrap();
    f.put("token", "ghp_cancel_test_token\n");
    let ci = format!(
        "[ci]\nkind = \"github-actions\"\napi = \"http://127.0.0.1:{port}\"\nrepo = \"o/r\"\ntoken = \"file:{}\"\nworkflow = \"ci.yml\"\npoll_s = 1\ntimeout_s = 300\n",
        f.dir.path().join("token").display()
    );
    let w = lw::world_with(
        "mode = \"direct-ci\"\nwindow = \"1s\"\nmax_size = 1\n[on_red]\nladder = [\"rerun-failed\", \"blame-by-author\", \"bisect\"]\n",
        &|_| ci.clone(),
        &[],
    );
    f.put("origin-path", w.s.origin.display().to_string());
    f.put("issues.json", "[]");
    let job = |id: u64, name: &str, conclusion: Option<&str>| {
        json!({"id": id, "name": name, "conclusion": conclusion,
               "status": if conclusion.is_some() { "completed" } else { "in_progress" },
               "html_url": format!("https://github.com/o/r/actions/runs/12/job/{id}"),
               "steps": [{"name": "test", "conclusion": "success"}]})
    };
    f.put(
        "jobs-12.json",
        json!([job(120, "test", Some("failure")), job(121, "build", None)]).to_string(),
    );
    // What the run shows from the second read on: nothing but the job the cancel ended.
    f.put(
        "jobs-12-next.json",
        json!([job(121, "build", Some("cancelled"))]).to_string(),
    );
    // The failed line is far above the end of the log that is kept.
    let log = format!(
        "ExportTest > defaultNames() FAILED\n{}",
        "Gradle still has something to say\n".repeat(600)
    );
    f.put("log-120.txt", log);
    f.put(
        "ci-runs.json",
        json!([{"id": 12, "name": "ci.yml", "path": ".github/workflows/ci.yml", "workflow_id": 12,
                "head_branch": "@ci", "status": "in_progress", "conclusion": null,
                "event": "push", "html_url": "https://github.com/o/r/actions/runs/12"}])
        .to_string(),
    );
    let t = w.task("one", &[("x/one.txt", "1")]);
    wait_for("it to be sent back", 180, || w.sent_back(t).is_some());
    let said = std::fs::read_to_string(w.d.task_dir(t).join("feedback-history.txt")).unwrap();
    assert!(
        said.contains("the failures are the earlier run's: test (")
            && said.contains("defaultNames"),
        "{said}"
    );
    assert!(!said.contains("could not verify"), "{said}");
}
