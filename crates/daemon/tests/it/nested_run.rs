// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: the commands are `sh` one-liners.

//! A `mason run` inside a command that already holds the same class runs at once: it must not
//! queue behind its own parent (2026-12-06: a task's command held the machine, so every compile
//! slot, and asked for one more inside itself; everything behind it waited too).

use crate::support;
use serde_json::json;
use std::process::{Command, Stdio};
use support::*;

/// The command as one shell word list.
fn shell_words(c: &Command) -> String {
    std::iter::once(c.get_program())
        .chain(c.get_args())
        .map(|a| format!("'{}'", a.to_string_lossy().replace('\'', "'\\''")))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn a_run_inside_a_run_that_holds_the_class_does_not_wait_for_it() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let mason = bin("mason-pipeline", "mason");
    let mut m = s.masond(&[], &[]);
    s.wait_daemon(&mut m);
    // One unit only: the outer run holds all there is.
    s.mason_ok(&["resources", "limit", "compile", "1"]);
    let run = |needs: &str, tail: &[&str]| {
        let mut c = Command::new(&mason);
        c.args(["--data-dir", &s.data_dir.display().to_string()])
            .args(["--config-dir", &s.config_dir.display().to_string()])
            .args(["run", "--needs", needs, "--"])
            .args(tail);
        c
    };
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    let inner = shell_words(&run(
        "compile",
        &[
            "sh",
            "-c",
            &format!("echo inner:$MASON_HELD > {}", out.display()),
        ],
    ));
    let mut outer = run("compile", &["sh", "-c", &inner])
        .env_remove("MASON_HELD")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut status = None;
    wait_for("the nested run to finish", 120, || {
        status = outer.try_wait().unwrap();
        status.is_some()
    });
    assert!(status.unwrap().success());
    assert_eq!(
        std::fs::read_to_string(&out).unwrap().trim(),
        "inner:compile"
    );
    let mut said = String::new();
    std::io::Read::read_to_string(&mut outer.stderr.take().unwrap(), &mut said).unwrap();
    assert!(said.contains("already held"), "{said}");

    // A class the outer run does not hold is still queued for, and both are named inside.
    s.mason_ok(&["resources", "limit", "gradle", "1"]);
    let inner = shell_words(&run(
        "gradle",
        &[
            "sh",
            "-c",
            &format!("echo inner:$MASON_HELD > {}", out.display()),
        ],
    ));
    let done = run("compile", &["sh", "-c", &inner])
        .env_remove("MASON_HELD")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(done.status.success());
    assert_eq!(
        std::fs::read_to_string(&out).unwrap().trim(),
        "inner:compile,gradle"
    );
    assert!(!String::from_utf8_lossy(&done.stderr).contains("already held"));

    // A run that holds the machine: nothing inside it waits for a class, as on 2026-12-06,
    // when the outer command was `--exclusive` and the inner one asked for `compile`.
    let inner = shell_words(&run(
        "compile",
        &[
            "sh",
            "-c",
            &format!("echo inner:$MASON_HELD > {}", out.display()),
        ],
    ));
    let mut outer = run("exclusive", &["sh", "-c", &inner])
        .env_remove("MASON_HELD")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut status = None;
    wait_for("the run inside an exclusive run to finish", 120, || {
        status = outer.try_wait().unwrap();
        status.is_some()
    });
    assert!(status.unwrap().success());
    assert_eq!(
        std::fs::read_to_string(&out).unwrap().trim(),
        "inner:exclusive"
    );
}
