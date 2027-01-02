// SPDX-License-Identifier: GPL-3.0-or-later

//! #5046: a takeover and a running `suites` schedule. The drain waits for a run the new daemon
//! could not go on with, and a run it does go on with keeps its row. Nothing waits for time:
//! the setup step and the suite block on files.

use crate::support::*;
use mason_core::full_test as full;
use mason_daemon::update_plan::{cost_now, scheduled_runs};
use mason_daemon::{update, Daemon};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const DEF: &str = r#"schema = 1
start = "setup"

[resource.compile]
count = 1

[step.setup]
type = "command"
category = "developing"
command = "while [ -d 'ROOT' ] && [ ! -f 'ROOT/setup-go' ]; do sleep 0.05; done"
next = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["checks"]
uses = { compile = 1 }
on_red = "develop"
max_rounds = 4
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;

const CHECKS: &str = "#!/bin/sh\necho 1..1\necho run >> 'ROOT/ran'\nwhile [ -d 'ROOT' ] && [ ! -f 'ROOT/go' ]; do sleep 0.05; done\necho 'ok 1 - alpha'\n";

fn daemon(s: &Scratch) -> Arc<Daemon> {
    let d = s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.debt_interval = Duration::ZERO;
        c.introspect_interval = Duration::from_secs(36_000);
    });
    let pid = *d.projects().keys().next().unwrap();
    d.fetch_remote(pid).unwrap();
    d.reload_definition(pid);
    assert!(
        d.current_def(pid).testing.suite("checks").is_some(),
        "{:?}",
        d.definition_error(pid)
    );
    d
}

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project(
        "scratch",
        "true",
        "[schedule.nightly]\nkind = \"suites\"\nwhen_quiet = \"30m\"\nsuites = [\"checks\"]\n",
    );
    let root = s.root.path().display().to_string();
    s.push_files(
        &[
            (".mason/mason.toml", &DEF.replace("ROOT", &root)),
            ("checks.sh", &CHECKS.replace("ROOT", &root)),
        ],
        "setup",
    );
    let d = daemon(&s);
    (s, d)
}

fn nightly(d: &Arc<Daemon>) -> std::thread::JoinHandle<String> {
    let d = d.clone();
    std::thread::spawn(move || {
        let p = d.project(*d.projects().keys().next().unwrap()).unwrap();
        let p = p.clone();
        let spec = mason_daemon::release_schedule::all_specs(&p)
            .into_iter()
            .find(|s| s.name == "nightly")
            .unwrap();
        mason_daemon::ci_schedule::run_suites(&d, &p, &spec, mason_daemon::daemon::now_ms())
    })
}

fn rows(d: &Daemon) -> Vec<mason_store::FullTestRow> {
    d.store.full_tests("scratch", "nightly").unwrap()
}

fn started(s: &Scratch) -> usize {
    std::fs::read_to_string(s.root.path().join("ran"))
        .unwrap_or_default()
        .lines()
        .count()
}

fn touch(root: &Path, name: &str) {
    std::fs::write(root.join(name), "").unwrap();
}

fn waited_for(d: &Daemon) -> Vec<String> {
    let st = d.update_status.lock().unwrap();
    st.wait.as_ref().map_or_else(Vec::new, |w| w.checks.clone())
}

#[test]
fn a_planned_takeover_waits_for_a_nightly_suites_run() {
    let (s, d) = world();
    let job = nightly(&d);
    wait_for("the nightly to hold its slots", 60, || {
        !scheduled_runs(&d).is_empty()
    });
    assert_eq!(cost_now(&d).scheduled_suites, 1);
    // An urgent update goes.
    update::drain_planned(&d, Duration::from_secs(3600), true);
    assert!(waited_for(&d).is_empty());
    // The checkout is still being set up: no host a new daemon could attach to.
    let d2 = d.clone();
    let drain = std::thread::spawn(move || {
        update::drain_planned(&d2, Duration::from_secs(3600), false);
    });
    wait_for("the drain to name the nightly", 60, || {
        waited_for(&d)
            .iter()
            .any(|l| l.starts_with("scratch scheduled suites `nightly`"))
    });
    assert!(!drain.is_finished());
    // Its suite starts in a step host, which the new daemon would go on with.
    touch(s.root.path(), "setup-go");
    wait_for("the drain to end", 60, || drain.is_finished());
    drain.join().unwrap();
    assert_eq!(rows(&d)[0].finished_ms, 0, "the run is still on");
    d.landing.set_draining(false);
    touch(s.root.path(), "go");
    job.join().unwrap();
    assert_eq!(cost_now(&d).scheduled_suites, 0);
}

#[test]
fn a_nightly_run_attached_to_after_a_takeover_keeps_its_row() {
    let (s, d) = world();
    touch(s.root.path(), "setup-go");
    let job = nightly(&d);
    wait_for("the suite to start", 60, || started(&s) == 1);
    let commit = rows(&d)[0].commit.clone();
    d.shut_down();
    job.join().unwrap();
    drop(d);
    // The tip has moved, as it has when there is an update to take over to.
    s.push_files(&[("more.txt", "more\n")], "move the tip");
    let d = daemon(&s);
    mason_daemon::introspect::tick(&d);
    wait_for("the nightly to be picked up", 60, || {
        !scheduled_runs(&d).is_empty()
    });
    touch(s.root.path(), "go");
    wait_for("the nightly to end", 60, || {
        rows(&d).iter().all(|r| r.finished_ms > 0)
    });
    let r = rows(&d);
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0].verdict, full::GREEN, "{r:?}");
    assert_eq!(r[0].commit, commit);
    assert_eq!(started(&s), 1, "attached to, not run again");
}
