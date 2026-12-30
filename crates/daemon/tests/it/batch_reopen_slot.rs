// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: signals and `sh` commands.

//! A daemon killed while a batch's suite runs leaves the command running under its step host.
//! The daemon started next counts the host's `test-suite` slot, and the reopened batch takes
//! that slot over instead of asking for another one beside its own command.

use crate::support;
use serde_json::{json, Value};
use std::path::Path;
use support::lw::host_section;
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.test-suite]
count = 2

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 2

[suite.integration]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
uses = { test-suite = 1 }
"#;

/// Whether a suite log of a batch under `dir` holds `line`.
fn logged(dir: &Path, line: &str) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let path = e.path();
            if path.is_dir() {
                return logged(&path, line);
            }
            let name = e.file_name().to_string_lossy().into_owned();
            name.ends_with("integration.log")
                && std::fs::read_to_string(&path).is_ok_and(|t| t.lines().any(|l| l == line))
        })
    })
}

/// Whether a step host under `dir` has recorded that a batch holds slots for it.
fn hold_recorded(dir: &Path) -> bool {
    mason_step_host::registry::Registry::new(dir.join("h"))
        .scan()
        .is_ok_and(|hosts| {
            hosts.iter().any(|h| {
                std::fs::read_to_string(h.info.dir.join("holds.kv"))
                    .is_ok_and(|t| t.contains("batch #"))
            })
        })
}

#[test]
fn a_reopened_batch_takes_over_the_test_suite_slot_of_its_running_suite() {
    let s = Scratch::new(
        "true",
        json!({"steps": {"develop": [[
            {"sh": "echo ok > one.txt; git add -A && git -c user.name=t -c user.email=t@t commit -qm work"},
            {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "$HEAD"}}}
        ]]}}),
    );
    let extra = format!(
        "{}[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"echo green\"\npoll_s = 1\n",
        host_section(&s, false, false)
    );
    s.write_project("scratch", "true", &extra);
    let ticks = s.root.path().join("ticks");
    let release = s.root.path().join("release");
    // The suite runs until released, counting aloud.
    let checks = format!(
        "#!/bin/sh\nn=0\nwhile [ ! -e '{}' ]; do n=$((n+1)); echo $n > '{}'; echo \"# tick $n\"; sleep 0.2; done\necho \"1..1\"\necho \"ok 1 - integration\"\n",
        release.display(),
        ticks.display()
    );
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            (
                ".mason/landing.toml",
                "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
            ),
            ("checks.sh", &checks),
        ],
        "setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let counted = || {
        std::fs::read_to_string(&ticks)
            .ok()
            .and_then(|t| t.trim().parse::<u64>().ok())
            .unwrap_or(0)
    };
    let mut first = s.masond(&[], &[]);
    wait_for("the daemon answers", 240, || {
        s.mason(&["status", "--json"]).status.success()
    });
    // A live limit, as a real machine has: the class is known when the next daemon starts.
    s.mason_ok(&["resources", "limit", "test-suite", "2"]);
    s.mason_ok(&["task", "add", "one", "--body", "Do it.", "--explored"]);
    wait_for("the batch's suite runs", 450, || counted() > 0);
    // The command can count before the daemon has written what its host holds. A daemon
    // killed in between leaves no record for the next one to count and hand to the batch.
    wait_for("the host's hold is recorded", 450, || {
        hold_recorded(&s.data_dir)
    });
    first.child.kill().unwrap();
    first.child.wait().unwrap();
    let _second = s.masond(&[], &[]);
    wait_for("the restarted daemon answers", 240, || {
        s.mason(&["status", "--json"]).status.success()
    });
    // A line the command wrote after the restart reaching the log shows the batch is back on
    // its host, so it has whatever lease it runs under.
    let next = format!("# tick {}", counted() + 5);
    wait_for("the batch reconnects to its host", 450, || {
        logged(&s.data_dir, &next)
    });
    let v: Value = serde_json::from_str(&s.mason_ok(&["resources", "--json"])).unwrap();
    let holders: Vec<&str> = v["holders"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|h| h["uses"]["test-suite"].as_u64().unwrap_or(0) > 0)
        .filter_map(|h| h["label"].as_str())
        .collect();
    assert_eq!(holders.len(), 1, "one slot, counted once: {v}");
    assert!(
        holders[0].starts_with("batch #") && holders[0].ends_with("(from before the restart)"),
        "the batch holds its host's slot, not a new one: {holders:?}"
    );
    std::fs::write(&release, "").unwrap();
    wait_for("the task lands", 450, || {
        let v: Value = serde_json::from_slice(&s.mason(&["task", "show", "0", "--json"]).stdout)
            .unwrap_or(Value::Null);
        v["state"].as_str() == Some("landed")
    });
    // The slot is free again once the batch is done with it.
    wait_for("the slot is released", 240, || {
        let v: Value = serde_json::from_str(&s.mason_ok(&["resources", "--json"])).unwrap();
        v["resources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["name"] == "test-suite" && r["used"] == 0)
    });
    kill_hosts(&s.data_dir);
}
