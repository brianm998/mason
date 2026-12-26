// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: signals and unix sockets.

//! #2992: a landing batch reopened in its first verification keeps the lint and suite results
//! it already has instead of running them again. Runs are counted (every start of the lint and
//! of the suite writes a line outside the repository); nothing is timed.

use crate::support;
use mason_store::Store;
use serde_json::{json, Value};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use support::lw::host_section;
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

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

[suite.lint]
command = "sh lintcheck.sh"
parser = "regex"
pass_regex = '^lint passed$'
fail_regex = '^error'
min_tests = 1
level = "landing"
"#;

fn script() -> Value {
    json!({"steps": {"develop": [[
        {"sh": "echo ok > file-$(basename \"$PWD\").txt; git add -A && git -c user.name=t -c user.email=t@t commit -qm \"work $(basename \"$PWD\")\""},
        {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "$HEAD"}}}
    ]]}})
}

/// What to do to the dead daemon's records before it is started again.
#[derive(Clone, Copy, PartialEq)]
enum Tamper {
    Nothing,
    /// Make the records say the runs were over another tree.
    OtherTree,
    /// Remove the lint run's exit record: its result was never collected.
    Uncollected,
}

struct Counts {
    lint: usize,
    suite: usize,
    landed: usize,
    notes: Vec<String>,
}

fn files_named(dir: &Path, suffix: &str, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            files_named(&p, suffix, out);
        } else if p
            .file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with(suffix))
        {
            out.push(p);
        }
    }
}

fn tamper(s: &Scratch, what: Tamper) {
    let mut found = vec![];
    match what {
        Tamper::Nothing => {}
        Tamper::OtherTree => {
            files_named(&s.data_dir, "-lint-lint0.check", &mut found);
            for p in &found {
                let t = std::fs::read_to_string(p).unwrap();
                let t: String = t
                    .lines()
                    .map(|l| {
                        if l.starts_with("key=") {
                            "key=another-tree".to_string()
                        } else {
                            l.to_string()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                std::fs::write(p, t + "\n").unwrap();
            }
            let mut att = vec![];
            files_named(&s.data_dir, ".attempts", &mut att);
            for p in &att {
                let t = std::fs::read_to_string(p).unwrap();
                let t: String = t
                    .lines()
                    .map(|l| {
                        let id = l.split('\t').next().unwrap_or("");
                        format!("{id}\tanother-tree\n")
                    })
                    .collect();
                std::fs::write(p, t).unwrap();
            }
            found.extend(att);
        }
        Tamper::Uncollected => {
            files_named(&s.data_dir, "-lint-lint0.exit", &mut found);
            for p in &found {
                std::fs::remove_file(p).unwrap();
            }
        }
    }
    if what != Tamper::Nothing {
        assert!(!found.is_empty(), "no record of the first run to change");
    }
}

/// Daemon `pid` is meant to die, so its death must not fail a wait. `wait_for` looks at its
/// condition first and for dead daemons second: a crash between the two looks ended the wait for
/// that very crash with "the test daemon exited while waiting" (#3941). Every wait below looks at
/// the child itself.
fn expect_exit(pid: u32) {
    DAEMONS.with(|d| d.borrow_mut().retain(|p| *p != pid));
}

fn scenario(crash_at: &str, what: Tamper) -> Counts {
    let s = Scratch::new("true", script());
    s.write_project("scratch", "true", &host_section(&s, false, false));
    let lints = s.root.path().join("lint-runs");
    let runs = s.root.path().join("suite-runs");
    let checks = format!(
        "#!/bin/sh\necho run >> {}\necho \"1..1\"\necho \"ok 1 - integration\"\n",
        runs.display()
    );
    let lint = format!(
        "#!/bin/sh\necho run >> {}\necho \"lint passed\"\n",
        lints.display()
    );
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            (
                ".mason/landing.toml",
                "mode = \"direct\"\nwindow = \"4s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n",
            ),
            ("checks.sh", &checks),
            ("lintcheck.sh", &lint),
        ],
        "setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let mut first = s.masond(&[], &[("MASON_CRASH_AT", crash_at)]);
    expect_exit(first.child.id());
    wait_for("the daemon to answer", 60, || {
        first.child.try_wait().ok().flatten().is_some()
            || s.mason(&["status", "--json"]).status.success()
    });
    for t in ["one", "two"] {
        let _ = s.mason(&["task", "add", t, "--body", "Do it.", "--explored"]);
    }
    // Both tasks must be recorded before the crash is waited for, so that batch formation
    // under load does not change which batch the crash hits (unless the daemon died first).
    wait_for("both tasks to be recorded", 120, || {
        first.child.try_wait().ok().flatten().is_some()
            || serde_json::from_slice::<Value>(&s.mason(&["task", "list", "--json"]).stdout)
                .ok()
                .and_then(|v| v["tasks"].as_array().map(Vec::len))
                == Some(2)
    });
    wait_for("the injected crash", 270, || {
        first.child.try_wait().unwrap().is_some()
    });
    let st = first.child.try_wait().unwrap().unwrap();
    assert_eq!(st.signal(), Some(9), "exited with {st}, not killed");
    let _first = first;
    let lines = |p: &Path| std::fs::read_to_string(p).map_or(0, |t| t.lines().count());
    assert!(lines(&lints) >= 1, "the lint ran before the crash");
    tamper(&s, what);
    let mut second = s.masond(&[], &[]);
    wait_for("the restarted daemon to answer", 240, || {
        if let Some(st) = second.child.try_wait().unwrap() {
            panic!("the restarted daemon exited: {st}");
        }
        s.mason(&["status", "--json"]).status.success()
    });
    let listed: Value = serde_json::from_str(&s.mason_ok(&["task", "list", "--json"])).unwrap();
    let have = listed["tasks"].as_array().map_or(0, Vec::len);
    for t in ["one", "two"].iter().skip(have) {
        s.mason_ok(&["task", "add", t, "--body", "Do it.", "--explored"]);
    }
    wait_for("the tasks to land", 450, || {
        (0..2).all(|i| {
            let v: Value = serde_json::from_slice(
                &s.mason(&["task", "show", &i.to_string(), "--json"]).stdout,
            )
            .unwrap_or(Value::Null);
            v["state"].as_str() == Some("landed")
        })
    });
    drop(second);
    kill_hosts(&s.data_dir);
    let store = Store::open(s.data_dir.join("store.db")).unwrap();
    let batches = store.batches(None, 50).unwrap();
    assert!(
        !batches.iter().any(|b| b.phase == "abandoned"),
        "a batch was abandoned: {:?}",
        batches.iter().map(|b| (b.id, &b.note)).collect::<Vec<_>>()
    );
    Counts {
        lint: lines(&lints),
        suite: lines(&runs),
        landed: batches.iter().filter(|b| b.phase == "landed").count(),
        notes: batches.iter().map(|b| b.note.clone()).collect(),
    }
}

#[test]
fn a_wait_for_the_injected_crash_is_not_failed_by_the_crash() {
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "exit 3"])
        .spawn()
        .unwrap();
    DAEMONS.with(|d| d.borrow_mut().push(child.id()));
    // Dead and not reaped: what `wait_for` finds when the crash lands between its two looks.
    while daemon_gone().is_none() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    expect_exit(child.id());
    // The condition sees the crash only after the look for dead daemons at the 20th poll.
    let mut polls = 0;
    let done = try_wait("the injected crash", 900, 1, || {
        polls += 1;
        if polls > 20 {
            Poll::Done
        } else {
            Poll::Pending
        }
    });
    let _ = child.wait();
    assert_eq!(done, Ok(()));
}

#[test]
fn a_reopened_batch_keeps_a_finished_suite_run_and_does_not_start_it_again() {
    // The crash comes after the suite run finished; the batch lands after the restart with the
    // suite started once in all.
    let c = scenario("suites_finished", Tamper::Nothing);
    assert_eq!(
        c.suite, c.landed,
        "the suite was started again: {:?}",
        c.notes
    );
    assert_eq!(
        c.lint, c.landed,
        "the lint was started again: {:?}",
        c.notes
    );
}

#[test]
fn a_reopened_batch_keeps_a_finished_lint_run() {
    let c = scenario("check_finished", Tamper::Nothing);
    assert_eq!(
        c.lint, c.landed,
        "the lint was started again: {:?}",
        c.notes
    );
    assert!(
        c.notes
            .iter()
            .any(|n| n.contains("result kept from before the restart")),
        "{:?}",
        c.notes
    );
}

#[test]
fn a_finished_run_of_another_tree_is_run_again() {
    let c = scenario("check_finished", Tamper::OtherTree);
    assert!(c.lint > c.landed, "the lint of another tree was kept");
    assert!(
        !c.notes
            .iter()
            .any(|n| n.contains("result kept from before the restart")),
        "{:?}",
        c.notes
    );
}

#[test]
fn an_uncollected_run_is_run_again() {
    let c = scenario("check_finished", Tamper::Uncollected);
    assert!(c.lint > c.landed, "the lint with no exit record was kept");
}
