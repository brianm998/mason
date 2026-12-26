// SPDX-License-Identifier: GPL-3.0-or-later

//! #1608: the base-red probe is placed as the task's own suite is. On a remote project it runs on
//! GitHub or a node, with no step host and no slot on this machine; on a local one it runs here.
//!
//! The task's own suite must be red here to trigger the comparison, so the switch starts at
//! `local`. The probe's checkout runs the worktree setup before the probe is placed; that setup
//! holds there until the test has set the switch, so every run of the task's own suite is over
//! by then and the probe alone is decided under the new mode. The fake GitHub accepts
//! connections and never answers, so a remote probe stays out and has written its hold record
//! (`remote-holds`).
//! Nothing here asserts a duration: each wait is on a file, and a probe that took another path
//! fails the wait at once, saying where things ran.

use crate::support;
use mason_core::*;
use serde_json::json;
use std::path::Path;
use support::*;

const WORKFLOW: &str = "name: mason-run\non:\n  workflow_dispatch:\n";
/// One test where three are needed: red with no failing test, so the base is compared.
const THIN_CHECKS: &str = "#!/bin/sh\necho \"1..1\"\necho \"ok 1 - a\"\n";

fn definition(gate: &Path) -> String {
    String::from(
        r#"schema = 1
start = "setup"

[resource.compile]
count = 1

[resource.test-suite]
count = 1

[step.setup]
type = "command"
category = "developing"
command = "sh GATE"
next = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { compile = 1, test-suite = 1 }
suites = ["checks"]
on_red = "develop"
max_rounds = 3
next = "land"

[suite.checks]
build = "true"
command = "sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"

[step.land]
type = "landing"
category = "landing"
"#,
    )
    .replace("GATE", &gate.display().to_string())
}

/// A host of the base probe's own build: `<prefix>-b<100 or more>-<suite>` (the task's is `-b0-`).
fn is_base_build(name: &str) -> bool {
    name.split("-b").skip(1).any(|rest| {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.len() >= 3 && rest[digits.len()..].starts_with('-')
    })
}

fn names(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// A world whose task's suite runs here and is red, with the gate its base checkout waits at.
fn world(
    url: &str,
) -> (
    Scratch,
    std::sync::Arc<mason_daemon::Daemon>,
    std::path::PathBuf,
) {
    std::env::set_var("MASON_T1608_TOKEN", "x");
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [[
            {"sh": "echo hi > hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"},
            {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
        ]]}}),
    );
    let gate_dir = tempfile::tempdir().unwrap().keep();
    let gate = gate_dir.join("gate.sh");
    // In the base probe's checkout (`base-<suite>`) only: say it is being set up, then wait for
    // the test to have set the switch.
    std::fs::write(
        &gate,
        format!(
            "case \"${{PWD##*/}}\" in base-*) ;; *) exit 0 ;; esac\ntouch {d}/started\nwhile [ ! -f {d}/go ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done\n",
            d = gate_dir.display(), owner = std::process::id()
        ),
    )
    .unwrap();
    s.write_project(
        "scratch",
        "false",
        &format!(
            "[remote_runs]\nkind = \"github-actions\"\napi = \"{url}\"\nrepo = \"o/r\"\ntoken = \"env:MASON_T1608_TOKEN\"\nruns_on = \"ubuntu-latest\"\n"
        ),
    );
    s.push_files(
        &[
            (".mason/mason.toml", &definition(&gate)),
            ("checks.sh", THIN_CHECKS),
            (".github/workflows/mason-run.yml", WORKFLOW),
        ],
        "project setup",
    );
    let d = s.start_with(|c| {
        c.base_red_poll = std::time::Duration::from_millis(200);
    });
    mason_daemon::place::set_global(&d, mason_daemon::place::Mode::Local, "test").unwrap();
    (s, d, gate_dir)
}

/// A task in a world where the switch is `mode` from the moment the base probe is about to be
/// placed. The last value is the fake GitHub: it must outlive the probe, or the probe's
/// requests are refused and it ends with no answer, sending the task back.
fn run_with(
    mode: mason_daemon::place::Mode,
) -> (
    Scratch,
    std::sync::Arc<mason_daemon::Daemon>,
    TaskId,
    support::listener::Listener,
) {
    let (url, _n, server) = crate::landing::silent_github();
    let (s, d, gate_dir) = world(&url);
    let t = file_task_as(
        &d,
        "Base probe",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_for("the base probe's checkout to be set up", 180, || {
        gate_dir.join("started").exists()
    });
    mason_daemon::place::set_global(&d, mode, "test").unwrap();
    std::fs::write(gate_dir.join("go"), "").unwrap();
    (s, d, t, server)
}

/// What a wait for the probe says when the probe can no longer do what is waited for.
fn went_elsewhere(d: &std::sync::Arc<mason_daemon::Daemon>, t: TaskId, why: &str) -> Poll {
    Poll::Never(format!(
        "{why}\nhosts: {:?}\nholds: {:?}\nplacements (shared by the tests of this process): {:?}\n{}",
        names(&d.cfg.hosts_dir()),
        names(&mason_daemon::remote::holds_dir(&d.cfg.hosts_dir())),
        mason_daemon::place::seen(Some(t.0)),
        describe_task(d, t),
    ))
}

#[test]
fn on_a_remote_project_the_base_probe_goes_out_and_starts_no_local_host() {
    let (_s, d, t, _github) = run_with(mason_daemon::place::Mode::Remote);
    let holds = mason_daemon::remote::holds_dir(&d.cfg.hosts_dir());
    let local_probe = || {
        names(&d.cfg.hosts_dir())
            .iter()
            .any(|n| n.contains("-bp") || is_base_build(n))
    };
    wait_poll("the base probe's hold record", 180, || {
        if names(&holds).iter().any(|n| n.contains("-bp")) {
            Poll::Done
        } else if local_probe() {
            went_elsewhere(&d, t, "the base probe started here")
        } else if state_of(&d, t) != State::Testing {
            went_elsewhere(&d, t, "the task left testing with no remote probe")
        } else {
            Poll::Pending
        }
    });
    let hosts = names(&d.cfg.hosts_dir());
    assert!(!local_probe(), "a local host for the base probe: {hosts:?}");
}

#[test]
fn on_a_local_project_the_base_probe_runs_here() {
    let (_s, d, t, _github) = run_with(mason_daemon::place::Mode::Local);
    let holds = mason_daemon::remote::holds_dir(&d.cfg.hosts_dir());
    wait_poll("the base-red wait", 180, || {
        let waiting = d
            .store
            .read_since(0, 100_000)
            .unwrap()
            .iter()
            .any(|e| matches!(&e.event.kind, EventKind::WaitStarted { class: Some(c), .. } if c == "base-red"));
        if waiting {
            Poll::Done
        } else if names(&holds).iter().any(|n| n.contains("-bp")) {
            went_elsewhere(&d, t, "the base probe went out")
        } else {
            Poll::Pending
        }
    });
    let hosts = names(&d.cfg.hosts_dir());
    assert!(
        hosts.iter().any(|n| n.contains("-bp")),
        "no local host for the base probe: {hosts:?}"
    );
}
