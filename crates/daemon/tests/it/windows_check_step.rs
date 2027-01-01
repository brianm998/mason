// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Decision 4756: a Windows suite in the test step never makes the step wait, and a green it
//! gets there is not run again for the same tree at landing. GitHub is the fake one, and the
//! project's `pickup_timeout` is short: a suite the step waited for as for any other would be
//! asked for again and again, and the step would never end.

use crate::support;
use crate::support::{bin, GroupChild};
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::json;
use std::process::Command;
use std::sync::Arc;
use support::*;

const DEFINITION: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["unit", "win"]
next = "land"

[step.land]
type = "landing"
category = "landing"

[binding.unit]
when = ["development", "test_step"]

[binding.portability]
when = ["development", "test_step"]

[impact]
"hello.txt" = ["unit", "win"]

[suite.unit]
command = "echo 1..1; echo 'ok 1 - unit'"
parser = "tap"
min_tests = 1
level = "unit"
remote = false

[suite.win]
command = "true"
parser = "tap"
min_tests = 1
level = "portability"
runs_on = "windows-2022"
"#;

const LANDING: &str = r#"mode = "direct"
window = "1s"
max_size = 1

[[tier]]
name = "clients"
suites = ["win"]
"#;

struct GitHub {
    dir: tempfile::TempDir,
    _server: GroupChild,
    api: String,
}

impl GitHub {
    /// A GitHub whose runs pass at once; `held`: no runner ever picks one up.
    fn new(held: bool) -> Self {
        std::env::set_var("MASON_T2800_TOKEN", "fake");
        let dir = tempfile::tempdir().unwrap();
        if held {
            std::fs::write(dir.path().join("run-hold"), "").unwrap();
        }
        assert!(Command::new("python3").args([
            "-I", "-c",
            "import sys, zipfile\nwith zipfile.ZipFile(sys.argv[1], 'w') as z:\n z.writestr('output.log', 'ok 1 - win\\n')\n z.writestr('result.json', '{\"code\":0,\"signal\":0,\"build_s\":0,\"run_s\":1}')",
        ]).arg(dir.path().join("run-artifact.zip")).status().unwrap().success());
        let port_file = dir.path().join("port");
        let mut server = GroupChild::spawn(
            Command::new(bin("mason-adapters", "fake-github"))
                .arg(dir.path())
                .arg(&port_file),
        )
        .unwrap();
        wait_for("fake GitHub to listen", 60, || {
            assert!(server.try_wait().unwrap().is_none());
            std::fs::read_to_string(&port_file).is_ok_and(|s| s.parse::<u16>().is_ok())
        });
        let port = std::fs::read_to_string(&port_file).unwrap();
        Self {
            dir,
            _server: server,
            api: format!("http://127.0.0.1:{port}"),
        }
    }

    fn dispatches(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("dispatch.log"))
            .unwrap_or_default()
            .matches("timeout_min")
            .count()
    }
}

/// One task that changes `hello.txt`, on a project whose runs go to `fake`.
fn start(fake: &GitHub, runners: bool) -> (Scratch, Arc<Daemon>, TaskId) {
    let turn = json!([
        {"sh": "echo hello > hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("true", json!({"steps": {"develop": [turn]}}));
    std::fs::write(
        fake.dir.path().join("origin-path"),
        s.origin.to_str().unwrap(),
    )
    .unwrap();
    s.write_project(
        "scratch",
        "true",
        &format!(
            "[remote_runs]\nkind = \"github-actions\"\napi = \"{}\"\nrepo = \"o/r\"\ntoken = \"env:MASON_T2800_TOKEN\"\nruns_on = \"ubuntu-latest\"\nmode = \"remote\"\npickup_timeout = 3\n",
            fake.api
        ),
    );
    s.push_files(
        &[
            (".mason/mason.toml", DEFINITION),
            (".mason/landing.toml", LANDING),
            (
                ".github/workflows/mason-run.yml",
                "name: mason-run\non:\n  workflow_dispatch:\n",
            ),
        ],
        "project setup",
    );
    let d = s.start();
    if !runners {
        // The owner's limit of none: every request for a runner unit waits.
        d.broker.set_limit(mason_scheduler::GHA, 0).unwrap();
    }
    let t = file_task_as(&d, "Windows", "Do it.", true, TrustSource::Owner, false);
    (s, d, t)
}

/// The step went on without a verdict for `win`: no red, no debt.
fn assert_left_to_landing(d: &Arc<Daemon>, t: TaskId) {
    let (verdict, note) = d.store.closing(t.0).unwrap().expect("a closing verdict");
    assert!(note.contains("win: left to landing"), "{verdict}: {note}");
    assert_eq!(verdict, "unverified", "{note}");
    assert!(d.store.debts(Some(t.0), true).unwrap().is_empty());
}

#[test]
fn a_run_no_runner_picks_up_leaves_the_suite_to_landing() {
    let fake = GitHub::new(true);
    let (_s, d, t) = start(&fake, true);
    // Landing's own run of `win` is not bounded: it stays queued, so the task stays there.
    wait_for("the step to end and landing to ask GitHub", 240, || {
        fake.dispatches() >= 2
    });
    assert_left_to_landing(&d, t);
    assert!(!d.world().unwrap().tasks[&t].state.is_terminal());
}

#[test]
fn no_free_runner_unit_leaves_the_suite_to_landing() {
    let fake = GitHub::new(false);
    let (_s, d, t) = start(&fake, false);
    wait_for("the step to end without a runner", 240, || {
        d.store
            .closing(t.0)
            .unwrap()
            .is_some_and(|(_, note)| note.contains("win: left to landing"))
    });
    assert_left_to_landing(&d, t);
    assert_eq!(fake.dispatches(), 0);
}

#[test]
fn a_green_on_the_landing_tree_is_not_run_again() {
    let fake = GitHub::new(false);
    let (_s, d, t) = start(&fake, true);
    wait_state(&d, t, State::Landed, 240);
    let (_, note) = d.store.closing(t.0).unwrap().expect("a closing verdict");
    assert!(!note.contains("left to landing"), "{note}");
    // The test step's run alone: landing took its green for the same tree.
    assert_eq!(fake.dispatches(), 1);
}
