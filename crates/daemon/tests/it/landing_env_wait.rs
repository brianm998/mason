// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

use crate::support::lw::{self, W};
use crate::support::{bin, wait_for, GroupChild, Scratch};
use mason_store::BatchRow;
use serde_json::json;
use std::path::Path;
use std::process::Command;

const DEFINITION: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[suite.earlier]
command = "sh earlier.sh"
parser = "tap"
remote = false

[suite.lint]
command = "sh lint.sh"
parser = "tap"
"#;

const LINT: &str = r#"#!/bin/sh
if [ -f x/red.txt ]; then
    echo 'Diff in x/red.txt:1:'
    exit 1
fi
echo 'ok 1 - lint'
"#;

fn world(fake: Option<&GitHub>, earlier_log: &Path) -> W {
    let place = if fake.is_some() { "remote" } else { "local" };
    let tier = format!(
        "window = \"60s\"\nmax_size = 2\n[[tier]]\nname = \"lint\"\nsuites = [\"earlier\", \"lint\"]\nwhere = \"{place}\"\n"
    );
    let earlier = format!(
        "echo earlier >> {}\necho 'ok 1 - earlier'\n",
        lw::q(&earlier_log.display().to_string())
    );
    let w = lw::world_with(
        &tier,
        &|s: &Scratch| {
            let Some(fake) = fake else {
                return String::new();
            };
            fake.put("origin-path", s.origin.to_str().unwrap());
            std::fs::write(
                s.config_dir.join("daemon.toml"),
                "[nodes]\nenabled = true\nstatus_every_s = 600\n",
            )
            .unwrap();
            format!(
                "[remote_runs]\nkind = \"github-actions\"\napi = \"{}\"\nrepo = \"o/r\"\ntoken = \"env:MASON_T2800_TOKEN\"\nruns_on = \"ubuntu-latest\"\nmode = \"remote\"\npickup_timeout = 3\n",
                fake.api
            )
        },
        &[
            (".mason/mason.toml", DEFINITION),
            (
                ".github/workflows/mason-run.yml",
                "name: mason-run\non:\n  workflow_dispatch:\n",
            ),
            ("earlier.sh", &earlier),
            ("lint.sh", LINT),
        ],
    );
    if fake.is_some() {
        // The node's last status says it is running all the jobs it can take.
        w.d.nodes.seed(
            "env-wait-node",
            "marmot",
            json!({"accepting": true, "jobs": {"max": 10, "running": 10}, "toolchains": {}}),
        );
        w.d.broker
            .set_pool_units(&mason_daemon::nodes::resource("env-wait-node"), 10);
    }
    w
}

struct GitHub {
    dir: tempfile::TempDir,
    _server: GroupChild,
    api: String,
}

impl GitHub {
    fn full() -> Self {
        std::env::set_var("MASON_T2800_TOKEN", "fake");
        let dir = tempfile::tempdir().unwrap();
        let port_file = dir.path().join("port");
        std::fs::write(dir.path().join("run-hold"), "").unwrap();
        assert!(Command::new("python3").args([
            "-I", "-c",
            "import sys, zipfile\nwith zipfile.ZipFile(sys.argv[1], 'w') as z:\n z.writestr('output.log', 'ok 1 - lint\\n')\n z.writestr('result.json', '{\"code\":0,\"signal\":0,\"build_s\":0,\"run_s\":1}')",
        ]).arg(dir.path().join("run-artifact.zip")).status().unwrap().success());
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

    fn put(&self, file: &str, text: &str) {
        std::fs::write(self.dir.path().join(file), text).unwrap();
    }

    fn cancellations(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("cancel.log"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn free_runner(&self) {
        std::fs::remove_file(self.dir.path().join("run-hold")).unwrap();
    }
}

fn latest(w: &W) -> Option<BatchRow> {
    w.d.store.batches(Some("scratch"), 1).unwrap().pop()
}

fn no_failed_phase(w: &W) {
    let phases = w.d.store.batch_phases("scratch", 10).unwrap();
    assert!(!phases.is_empty());
    assert!(phases.iter().all(|r| r.phase != "failed"), "{phases:?}");
}

#[test]
fn lint_lands_after_two_placements_find_no_room() {
    let fake = GitHub::full();
    let log = fake.dir.path().join("earlier");
    let w = world(Some(&fake), &log);
    let a = w.task("first", &[("x/first.txt", "a")]);
    let b = w.task("second", &[("x/second.txt", "b")]);
    wait_for("two unpicked runs to give lint back", 120, || {
        fake.cancellations() >= 2
    });
    fake.free_runner();
    wait_for("both tasks to land", 120, || w.landed(a) && w.landed(b));
    assert_eq!(std::fs::read_to_string(log).unwrap(), "earlier\n");
    no_failed_phase(&w);
}

#[test]
fn lint_exhaustion_holds_the_same_batch_and_keeps_earlier_results() {
    let fake = GitHub::full();
    let log = fake.dir.path().join("earlier");
    let w = world(Some(&fake), &log);
    let a = w.task("first", &[("x/first.txt", "a")]);
    let b = w.task("second", &[("x/second.txt", "b")]);
    wait_for("the retry bound to hold the batch", 180, || {
        latest(&w).is_some_and(|r| r.phase == "waiting")
    });
    let held = latest(&w).unwrap();
    assert_eq!(held.phase, "waiting");
    assert!(held.finished_at.is_none());
    assert!(
        held.note
            .contains("lint: waiting for a node slot or GitHub runner"),
        "{}",
        held.note
    );
    for task in [a, b] {
        assert!(held.tasks.split(',').any(|t| t == task.0.to_string()));
        assert!(w.sent_back(task).is_none());
        assert!(!w.landed(task));
    }
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "earlier\n");
    fake.free_runner();
    wait_for("the held batch to resume and land", 120, || {
        w.landed(a) && w.landed(b)
    });
    assert_eq!(latest(&w).unwrap().id, held.id);
    assert_eq!(std::fs::read_to_string(log).unwrap(), "earlier\n");
    no_failed_phase(&w);
}

#[test]
fn real_lint_red_still_sends_back_the_task() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(None, &dir.path().join("earlier"));
    let bad = w.task("lint red", &[("x/red.txt", "bad")]);
    let good = w.task("clean", &[("x/good.txt", "good")]);
    wait_for("lint to send back the bad task", 120, || {
        w.sent_back(bad).is_some()
    });
    wait_for("the clean task to land", 120, || w.landed(good));
    assert!(!w.on_main("x/red.txt"));
    let phases = w.d.store.batch_phases("scratch", 10).unwrap();
    assert!(phases.iter().any(|r| r.phase == "red"), "{phases:?}");
    assert!(phases.iter().all(|r| r.phase != "waiting"), "{phases:?}");
}
