// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! A run that writes no output gets a stack dump (s4860): saved beside its log by the dump
//! command (a fake one here), and named in the feedback of its red.

use crate::support::*;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_silent_suite_gets_a_dump_and_its_red_names_it() {
    let work = tempfile::tempdir().unwrap();
    let (suite, dumper) = (work.path().join("t.sh"), work.path().join("dump.sh"));
    let dumped = work.path().join("dumped");
    // One line, then nothing until the dump was taken (the count bounds a failing test).
    script(
        &suite,
        &format!(
            "echo started; i=0; while [ ! -e {d} ] && [ $i -lt 600 ]; do sleep 0.2; i=$((i+1)); done; exit 1",
            d = dumped.display()
        ),
    );
    script(
        &dumper,
        &format!("echo \"fake frame of $1\"; touch {}", dumped.display()),
    );
    let s = Scratch::new("true", happy_script());
    s.write_project("scratch", &suite.display().to_string(), "dump_after_s = 1");
    let d = s.start_with(|c| {
        c.watch_tick = Duration::from_millis(100);
        c.dump_cmd = Some(dumper.clone());
    });
    let t = file_task(&d, "Writes one line and waits");
    let said =
        || std::fs::read_to_string(d.task_dir(t).join("feedback-history.txt")).unwrap_or_default();
    wait_for("the red's feedback to name the dump", 120, || {
        let said = said();
        said.contains("stack saved to") && said.contains("fake frame of")
    });
    let said = said();
    let path = said
        .split("stack saved to ")
        .nth(1)
        .and_then(|r| r.split(".stacks.txt").next())
        .map(|p| format!("{p}.stacks.txt"))
        .unwrap_or_default();
    assert!(
        std::fs::read_to_string(&path)
            .unwrap_or_default()
            .contains("fake frame of"),
        "no dump at `{path}`: {said}"
    );
}
