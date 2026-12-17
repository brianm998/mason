// SPDX-License-Identifier: GPL-3.0-or-later

//! #2183, as P4 left it: a batch's round 1 runs on GitHub and each answered poll shows on every
//! member's landing record and counts as activity for the pipeline-wide stall alarm. When develop
//! moves under the batch, the fold is checked by lint and build only: no second GitHub run, the
//! suites are owed by the landed tasks.
//!
//! `fake-github` serves the runs: while its `run-running` text is part of a run's branch, that run
//! is in progress at step 4 of 7. No duration is asserted: the clock in the stall check is the
//! one the poll left on the records.

use crate::support;
use mason_core::progress::Progress;
use mason_core::*;
use std::process::{Child, Command};
use std::time::Instant;
use support::lw::*;
use support::{bin, wait_for, wait_for_exact};

/// The whole body's wait budget. Each wait below takes what is left of it, so four waits that
/// each stall cannot add up to the runner's 3600 s limit (#3087).
const BUDGET_S: u64 = 900;

/// As `wait_for_exact`, with whatever is left of the body's one deadline.
fn wait_within(start: Instant, what: &str, mut f: impl FnMut() -> bool) {
    let left = BUDGET_S.saturating_sub(start.elapsed().as_secs()).max(1);
    wait_for_exact(what, left, 50, &mut f);
}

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
    let start = Instant::now();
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
    wait_within(start, "round 1's run to show on every member", || {
        let m = members_in(&w, "verifying");
        !m.is_empty()
            && m.iter()
                .all(|(_, p)| p.message == "batch: integration on GitHub: step 4 of 7 (cargo test)")
    });

    // Each answered poll of round 1's run refreshes every member's record, and the stall alarm
    // counts that as activity: no event for ages, but the run answered at `polled`.
    let first: Vec<(TaskId, u64)> = members_in(&w, "verifying")
        .iter()
        .map(|(t, p)| (*t, p.alive_ms()))
        .collect();
    wait_within(start, "another answered poll of round 1's run", || {
        let m = members_in(&w, "verifying");
        !m.is_empty()
            && m.iter()
                .all(|(t, p)| first.iter().any(|(ft, at)| ft == t && p.alive_ms() > *at))
    });
    let polled = members_in(&w, "verifying")
        .iter()
        .map(|(_, p)| p.alive_ms())
        .min()
        .unwrap();
    let wd = w.d.world().unwrap();
    let tasks: Vec<&Task> = wd.tasks.values().collect();
    let outputs = w.d.progress_last_outputs();
    let now = now_ms();
    let after = now.saturating_sub(polled) + 1_000;
    assert!(
        mason_daemon::attention::stall_check(&tasks, 1, &outputs, now, after).is_none(),
        "an answered GitHub poll did not count as activity: {outputs:?}, polled at {polled}"
    );

    // Develop moves under it; round 1 then finishes and the batch folds the move in. The fold is
    // checked by lint and build only (P4): no second GitHub run of the suites, which are owed.
    w.s.push_files(&[("other.txt", "o")], "develop moves");
    fake.remove("run-running");
    wait_within(start, "both to land", || w.landed(a) && w.landed(b));
    assert!(w.on_main("other.txt") && w.on_main("x/one.txt") && w.on_main("x/two.txt"));
    // The suites the fold did not run again are owed by the landed tasks.
    let owed = [a, b]
        .iter()
        .flat_map(|t| w.d.store.debts(Some(t.0), false).unwrap())
        .filter(|r| r.scope == "suite:integration")
        .count();
    assert!(owed > 0, "no suite debt for the fold's skipped suites");
}
