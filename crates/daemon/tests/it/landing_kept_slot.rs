// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: `sh` commands.

//! One `test-suite` slot of this machine is kept for a landing batch that has not landed: with
//! every other slot taken by work that is not a landing's, the batch still runs its suite.

use crate::support;
use serde_json::{json, Value};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use support::lw::host_section;
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.test-suite]
count = 3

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

#[test]
fn a_batch_lands_while_other_work_holds_every_test_suite_slot_it_may() {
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
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            (
                ".mason/landing.toml",
                "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
            ),
            ("checks.sh", "#!/bin/sh\necho \"1..1\"\necho \"ok 1 - integration\"\n"),
        ],
        "setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let daemon = s.masond(&[], &[]);
    wait_for("the daemon answers", 240, || {
        s.mason(&["status", "--json"]).status.success()
    });
    s.mason_ok(&["resources", "limit", "test-suite", "3"]);
    // Three people's runs, one after the other, ask for a slot each and keep it for as long as
    // the test lasts: without a slot kept for landing they would hold all three.
    let release = s.root.path().join("release");
    let run = |n: u8| {
        let held = s.root.path().join(format!("held{n}"));
        let script = format!(
            "touch '{}'; while [ ! -e '{}' ]; do sleep 0.1; done",
            held.display(),
            release.display()
        );
        Command::new(bin("mason-pipeline", "mason"))
            .args(["--data-dir", &s.data_dir.display().to_string()])
            .args(["--config-dir", &s.config_dir.display().to_string()])
            .args(["run", "--needs", "test-suite", "--", "sh", "-c", &script])
            .env_remove("MASON_HELD")
            .env_remove("MASON_TASK")
            .stdin(Stdio::null())
            .spawn()
            .expect("mason run starts")
    };
    let mut first = run(1);
    wait_for("the first run holds its slot", 240, || {
        s.root.path().join("held1").exists()
    });
    let mut second = run(2);
    wait_for("the second run holds its slot", 240, || {
        s.root.path().join("held2").exists()
    });
    let mut third = run(3);
    wait_for("the third run holds or waits", 240, || {
        let v: Value = serde_json::from_str(&s.mason_ok(&["resources", "--json"])).unwrap();
        let of = |k: &str| v[k].as_array().map_or(0, Vec::len);
        of("holders") + of("waiting") >= 3
    });
    s.mason_ok(&["task", "add", "one", "--body", "Do it.", "--explored"]);
    let end = Instant::now() + Duration::from_secs(450);
    loop {
        let v: Value = serde_json::from_slice(&s.mason(&["task", "show", "0", "--json"]).stdout)
            .unwrap_or(Value::Null);
        if v["state"].as_str() == Some("landed") {
            break;
        }
        assert!(Instant::now() < end, "the task never landed: {v}");
        std::thread::sleep(Duration::from_millis(100));
    }
    std::fs::write(&release, "").unwrap();
    let _ = first.wait();
    let _ = second.wait();
    let _ = third.wait();
    drop(daemon);
    kill_hosts(&s.data_dir);
}
