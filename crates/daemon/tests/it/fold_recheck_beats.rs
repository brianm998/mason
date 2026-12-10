// SPDX-License-Identifier: GPL-3.0-or-later

//! #2183: a landing batch whose base moves while it verifies re-checks the folded tree on GitHub
//! before it pushes. While that fold run is out, each answered poll shows on every member's
//! landing record (`develop moved (...); re-checking: integration on GitHub: step 4 of 7 (cargo
//! test)`), and counts as activity for the pipeline-wide stall alarm, so an answered fold run is
//! not "the pipeline has stopped moving".
//!
//! `fake-github` serves the runs: while its `run-running` text is part of a run's branch, that run
//! is in progress at step 4 of 7. No duration is asserted: the clock in the stall check is the
//! one the poll left on the records.

use crate::support;
use mason_core::progress::Progress;
use mason_core::*;
use std::process::{Child, Command};
use support::lw::*;
use support::{bin, wait_for};

const WORKFLOW: &str = "name: mason-run\non:\n  workflow_dispatch:\n";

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
        Fake { dir, child, port }
    }

    fn put(&self, name: &str, text: &str) {
        std::fs::write(self.dir.path().join(name), text).unwrap();
    }

    fn remove(&self, name: &str) {
        let _ = std::fs::remove_file(self.dir.path().join(name));
    }

    /// A green run's artifact, as each run's: `run-artifact-red.zip` (the same bytes) gives each
    /// commit's run its own id, so round 1 and the fold are two runs.
    fn artifact(&self) {
        let zip = self.dir.path().join("run-artifact.zip");
        let ok = Command::new("python3")
            .args([
                "-I",
                "-c",
                "import sys, zipfile\nz = zipfile.ZipFile(sys.argv[1], 'w')\nz.writestr('output.log', '1..1\\nok 1 - integration\\n')\nz.writestr('result.json', '{\"code\": 0, \"signal\": 0, \"build_s\": 1, \"run_s\": 2}')\nz.close()\n",
            ])
            .arg(&zip)
            .status()
            .unwrap()
            .success();
        assert!(ok, "could not write the run artifact");
        std::fs::copy(&zip, self.dir.path().join("run-artifact-red.zip")).unwrap();
    }

    fn api(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// The landing records of the members of the batch that is in `phase` now, with their tasks.
fn members_in(w: &W, phase: &str) -> Vec<(TaskId, Progress)> {
    let Some(row) =
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .into_iter()
            .find(|b| b.finished_at.is_none() && b.phase == phase)
    else {
        return vec![];
    };
    row.tasks
        .split(',')
        .filter_map(|x| x.parse().ok())
        .flat_map(|t| {
            w.d.progress_of_task(TaskId(t))
                .into_iter()
                .map(move |p| (TaskId(t), p))
        })
        .collect()
}

#[test]
fn a_fold_re_check_on_github_shows_on_every_member_and_is_no_stall() {
    let fake = Fake::start();
    fake.artifact();
    // Round 1 stays out until the base has moved.
    fake.put("run-running", "integration");
    std::env::set_var("MASON_T2183_TOKEN", "x");
    let api = fake.api();
    let extra = move |_: &support::Scratch| {
        format!(
            "[remote_runs]\nkind = \"github-actions\"\napi = \"{api}\"\nrepo = \"o/r\"\ntoken = \"env:MASON_T2183_TOKEN\"\nruns_on = \"ubuntu-latest\"\n"
        )
    };
    let w = world_with(
        "window = \"1s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
        &extra,
        &[(".github/workflows/mason-run.yml", WORKFLOW)],
    );
    fake.put("origin-path", w.s.origin.to_str().unwrap());
    mason_daemon::place::set_global(&w.d, mason_daemon::place::Mode::Remote, "test").unwrap();
    let a = w.task("one", &[("x/one.txt", "1")]);
    let b = w.task("two", &[("x/two.txt", "1")]);

    // Round 1 is out on GitHub: every member says what it is doing (s1444, #2183).
    wait_for("round 1's run to show on every member", 240, || {
        let m = members_in(&w, "verifying");
        !m.is_empty()
            && m.iter()
                .all(|(_, p)| p.message == "batch: integration on GitHub: step 4 of 7 (cargo test)")
    });

    // Develop moves under it; round 1 then finishes and the batch folds the move in.
    w.s.push_files(&[("other.txt", "o")], "develop moves");
    fake.put("run-running", "-fold-");
    let want = "re-checking: integration on GitHub: step 4 of 7 (cargo test)";
    let mut first: Vec<(TaskId, u64)> = vec![];
    wait_for("the fold's run to show on every member", 240, || {
        let m = members_in(&w, "promoting");
        let ok = !m.is_empty()
            && m.iter().all(|(_, p)| {
                p.message.starts_with("batch: develop moved (") && p.message.ends_with(want)
            });
        if ok {
            first = m.iter().map(|(t, p)| (*t, p.updated_at_ms)).collect();
        }
        ok
    });
    // Each answered poll of the fold's run refreshes every member's record.
    wait_for("another answered poll of the fold's run", 240, || {
        let m = members_in(&w, "promoting");
        !m.is_empty()
            && m.iter().all(|(t, p)| {
                first
                    .iter()
                    .any(|(ft, at)| ft == t && p.updated_at_ms > *at)
            })
    });
    let polled = members_in(&w, "promoting")
        .iter()
        .map(|(_, p)| p.updated_at_ms)
        .min()
        .unwrap();

    // The stall alarm's own check, with the inputs it reads: no event for ages, but the fold's
    // run answered at `polled`. A stall threshold just past that answer is not crossed.
    let wd = w.d.world().unwrap();
    let tasks: Vec<&Task> = wd.tasks.values().collect();
    let outputs = w.d.progress_last_outputs();
    let now = now_ms();
    let after = now.saturating_sub(polled) + 1_000;
    assert!(
        mason_daemon::attention::stall_check(&tasks, 1, &outputs, now, after).is_none(),
        "an answered GitHub poll did not count as activity: {outputs:?}, polled at {polled}"
    );
    // (What the alert would name is `promote_reasons`' unit test: the promote state is kept per
    // batch id in the process, which other worlds of this binary share.)

    fake.remove("run-running");
    wait_for("both to land", 240, || w.landed(a) && w.landed(b));
    assert!(w.on_main("other.txt") && w.on_main("x/one.txt") && w.on_main("x/two.txt"));
}
