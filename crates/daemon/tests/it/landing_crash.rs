// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: signals, permission bits or unix sockets. Windows coverage comes with the later port tasks.

//! Crash injection through a batch with a culprit: the real `masond` is killed
//! at each landing phase (including the red one), restarted, and the result
//! must be the same as if nothing had happened: the clean task landed exactly
//! once, the culprit was never landed, and the batch left no mess.

use crate::support;
use mason_core::*;
use mason_store::Store;
use serde_json::{json, Value};
use std::os::unix::process::ExitStatusExt;
use std::time::{Duration, Instant};
use support::lw::{ci_section, host_section};
use support::*;

const CHECKS: &str = r#"#!/bin/sh
echo "1..1"
if [ -f red.integration ]; then echo "not ok 1 - integration"; exit 1; fi
echo "ok 1 - integration"
"#;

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
"#;

fn landing(mode: &str) -> String {
    format!("mode = \"{mode}\"\nwindow = \"4s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n")
}

/// Task 0 adds a clean file; task 1 (its directory is named `1`) adds the red marker too.
fn script() -> Value {
    json!({"steps": {"develop": [[
        {"sh": "echo ok > file-$(basename \"$PWD\").txt; [ \"$(basename \"$PWD\")\" = 1 ] && echo x > red.integration; git add -A && git -c user.name=t -c user.email=t@t commit -qm \"work $(basename \"$PWD\")\""},
        {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "$HEAD"}}}
    ]]}})
}

fn run(point: &str, mode: &str) -> Result<(), String> {
    let s = Scratch::new("true", script());
    let extra = match mode {
        "direct-ci" | "local-only-ci" => ci_section(&s).0,
        "direct" => String::new(),
        _ => format!(
            "{}[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"echo green\"\npoll_s = 1\n",
            host_section(&s, false, mode == "host-queue")
        ),
    };
    s.write_project("scratch", "true", &extra);
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            (".mason/landing.toml", &landing(mode)),
            ("checks.sh", CHECKS),
        ],
        "setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let mut first = s.masond(&[], &[("MASON_CRASH_AT", point)]);
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(60)
        && first.child.try_wait().ok().flatten().is_none()
        && !s.mason(&["status", "--json"]).status.success()
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    // A request the busy machine made fail before the daemon recorded anything is repeated, or
    // the injected crash would never be reached; once the daemon is gone, or the task is
    // recorded, it is not (decision 0165).
    for (i, t) in ["clean", "culprit"].iter().enumerate() {
        let file_end = Instant::now() + Duration::from_secs(600);
        loop {
            let o = s.mason(&["task", "add", t, "--body", "Do it.", "--explored"]);
            if o.status.success() || first.child.try_wait().ok().flatten().is_some() {
                break;
            }
            let listed: Value =
                serde_json::from_slice(&s.mason(&["task", "list", "--json"]).stdout)
                    .unwrap_or(Value::Null);
            if listed["tasks"].as_array().is_some_and(|l| l.len() > i) {
                break;
            }
            if Instant::now() > file_end {
                return Err(format!("the task {t} could not be filed"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let end = Instant::now() + Duration::from_secs(600);
    loop {
        if let Some(st) = first.child.try_wait().map_err(|e| e.to_string())? {
            if st.signal() == Some(9) {
                break;
            }
            return Err(format!("exited with {st} instead of being killed"));
        }
        if Instant::now() > end {
            return Err("the injected crash never happened".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _first = first;
    let mut second = s.masond(&[], &[]);
    let started = Instant::now();
    while !s.mason(&["status", "--json"]).status.success() {
        if started.elapsed() > Duration::from_secs(240) {
            return Err("the restarted daemon never answered".into());
        }
        if let Some(st) = second.child.try_wait().map_err(|e| e.to_string())? {
            return Err(format!("the restarted daemon exited: {st}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // A crash before a task was recorded: the client files it again.
    let listed: Value = serde_json::from_str(&s.mason_ok(&["task", "list", "--json"]))
        .map_err(|e| e.to_string())?;
    let have = listed["tasks"].as_array().map_or(0, Vec::len);
    for t in ["clean", "culprit"].iter().skip(have) {
        s.mason_ok(&["task", "add", t, "--body", "Do it.", "--explored"]);
    }
    let end = Instant::now() + Duration::from_secs(600);
    loop {
        let v: Value = serde_json::from_slice(&s.mason(&["task", "show", "0", "--json"]).stdout)
            .unwrap_or(Value::Null);
        if v["state"].as_str() == Some("landed") {
            break;
        }
        if Instant::now() > end {
            return Err(format!("the clean task never landed: {v:#}"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // The culprit goes back for rework and, with a script that has one turn, ends failed
    // or waiting; what matters is that it never landed.
    // A task the red ladder parks is sent back at the top of the next round, before the batch
    // finishes and records who it parked. So "the culprit left landing" says nothing about what
    // the batch shows yet (a task also passes through other states while the restarted daemon
    // picks its work up again): wait for the batch itself to show the clean task landed and the
    // culprit parked, which is the property under test, and fail at once if the culprit landed.
    let end = Instant::now() + Duration::from_secs(180);
    loop {
        let v: Value = serde_json::from_slice(&s.mason(&["task", "show", "1", "--json"]).stdout)
            .unwrap_or(Value::Null);
        if v["state"].as_str() == Some("landed") {
            return Err("the culprit landed".into());
        }
        // The command line shows the batches: the clean task landed, the culprit was parked. A
        // clean task a crash left on the base before its batch could record it is marked landed
        // from the queue with no batch (#3176), and the line says so instead of `landed [0]`.
        let shown = s.mason_ok(&["landing"]);
        let clean_landed = shown.contains("landed [0]")
            || shown.contains("1 marked landed: already on the base");
        if shown.contains("batch #") && clean_landed && shown.contains("parked [1]") {
            break;
        }
        if Instant::now() > end {
            return Err(format!(
                "`mason landing` does not show the batch (the culprit is {}):\n{shown}",
                v["state"]
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // A half of a red batch that passed its split lands while the search goes on (#1396), so the
    // clean task is shown landed before the batch is over: let it finish and delete its
    // integration branch before the daemon is stopped.
    let end = Instant::now() + Duration::from_secs(120);
    while !sh(&s.repo, &["branch", "--list", "mason/int/*"])
        .trim()
        .is_empty()
        && Instant::now() < end
    {
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(second);
    kill_hosts(&s.data_dir);
    let log = s.origin_log();
    let clean = log.iter().filter(|m| *m == "work 0").count();
    if clean != 1 {
        return Err(format!(
            "the clean commit is on the remote {clean} times: {log:?}"
        ));
    }
    if log.iter().any(|m| m == "work 1") {
        return Err(format!("the culprit's commit reached the remote: {log:?}"));
    }
    if sh(&s.origin, &["ls-tree", "--name-only", "main"])
        .lines()
        .any(|f| f == "red.integration")
    {
        return Err("the red marker reached the base".into());
    }
    // Nothing of the batch is left on the host: no candidate branch, no open pull request.
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let refs = sh(
            &s.origin,
            &[
                "for-each-ref",
                "--format=%(refname:short)",
                "refs/heads/mason",
            ],
        );
        let open_prs = std::fs::read_dir(s.root.path().join("host-state/prs"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                std::fs::read_to_string(e.path()).is_ok_and(|t| t.contains("\"state\":\"open\""))
            })
            .count();
        if refs.trim().is_empty() && open_prs == 0 {
            break;
        }
        if Instant::now() > end {
            return Err(format!(
                "left on the host: branches [{refs}], {open_prs} open pull request(s)"
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let store = Store::open(s.data_dir.join("store.db")).map_err(|e| e.to_string())?;
    store
        .verify()
        .map_err(|e| format!("log and projections disagree: {e}"))?;
    let w = store.world().map_err(|e| e.to_string())?;
    if w.tasks[&TaskId(0)].landed != Some(LandedOutcome::Merged) {
        return Err("the clean task is not recorded as merged".into());
    }
    let sent_back = store
        .read_since(0, 100_000)
        .map_err(|e| e.to_string())?
        .iter()
        .any(|e| matches!(&e.event.kind, EventKind::SentBack { task, .. } if task.0 == 1));
    if !sent_back {
        return Err("the culprit was not sent back".into());
    }
    // No integration branch is left behind once a batch is over. The batch row is finished
    // before the landing code deletes the batch's disposable integration branch (landing.rs,
    // `record(.., true)` and then `branch -D`), so one read can see a finished batch whose
    // branch is about to go: poll until no branch is left, and fail only if one stays while
    // every batch is finished.
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let left = sh(&s.repo, &["branch", "--list", "mason/int/*"]);
        if left.trim().is_empty() {
            break;
        }
        let batches = store.batches(None, 50).map_err(|e| e.to_string())?;
        if batches.iter().any(|b| b.finished_at.is_none()) {
            break;
        }
        if Instant::now() > end {
            let wts = sh(&s.repo, &["worktree", "list"]);
            let all = sh(&s.repo, &["branch", "--list"]);
            return Err(format!(
                "integration branches left behind: {left}\nworktrees:\n{wts}\nbranches:\n{all}"
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

const POINTS: &[&str] = &[
    "batch_formed",
    "batch_merged",
    "batch_red",
    "batch_verified",
    "batch_before_promote",
    "batch_after_promote",
    "land_before_event",
];

#[test]
fn killing_the_daemon_at_each_landing_phase_of_a_batch_with_a_culprit_loses_and_repeats_nothing() {
    let results: Vec<(String, Result<(), String>)> = std::thread::scope(|sc| {
        let hs: Vec<_> = POINTS
            .iter()
            .filter(|p| crate::support::crash_sampled(&format!("direct@{p}")))
            .map(|p| (p.to_string(), sc.spawn(move || run(p, "direct"))))
            .collect();
        hs.into_iter()
            .map(|(p, h)| {
                (
                    p,
                    h.join()
                        .unwrap_or_else(|_| Err("the scenario panicked".into())),
                )
            })
            .collect()
    });
    let failures: Vec<String> = results
        .into_iter()
        .filter_map(|(p, r)| r.err().map(|e| format!("{p}: {e}")))
        .collect();
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// One `#[test]` per (mode, point), so libtest runs each within its world limit and the shard
/// script can place them on different shards. `GENERATED_CASES` lists the same pairs.
macro_rules! ci_crash_tests {
    ($($name:ident => ($mode:literal, $point:literal),)*) => {
        mod ci_at {
            $(
                #[test]
                fn $name() {
                    if !crate::support::crash_sampled(concat!($mode, "@", $point)) {
                        return;
                    }
                    if let Err(e) = super::run($point, $mode) {
                        panic!("{} @ {}: {e}", $mode, $point);
                    }
                }
            )*
        }
        const GENERATED_CASES: &[(&str, &str)] = &[$(($mode, $point)),*];
    };
}

ci_crash_tests! {
    direct_ci_ci_pushed => ("direct-ci", "ci_pushed"),
    direct_ci_ci_finished => ("direct-ci", "ci_finished"),
    direct_ci_batch_red => ("direct-ci", "batch_red"),
    direct_ci_batch_before_promote => ("direct-ci", "batch_before_promote"),
    direct_ci_batch_after_promote => ("direct-ci", "batch_after_promote"),
    pr_batch_pr_pushed => ("pr-batch", "pr_pushed"),
    pr_batch_pr_opened => ("pr-batch", "pr_opened"),
    pr_batch_pr_checked => ("pr-batch", "pr_checked"),
    pr_batch_batch_before_promote => ("pr-batch", "batch_before_promote"),
    pr_batch_batch_after_promote => ("pr-batch", "batch_after_promote"),
    host_queue_pr_opened => ("host-queue", "pr_opened"),
    host_queue_batch_before_promote => ("host-queue", "batch_before_promote"),
    host_queue_batch_after_promote => ("host-queue", "batch_after_promote"),
}

#[test]
fn every_ci_crash_case_has_its_own_test() {
    let want: &[(&str, &[&str])] = &[
        (
            "direct-ci",
            &[
                "ci_pushed",
                "ci_finished",
                "batch_red",
                "batch_before_promote",
                "batch_after_promote",
            ],
        ),
        (
            "pr-batch",
            &[
                "pr_pushed",
                "pr_opened",
                "pr_checked",
                "batch_before_promote",
                "batch_after_promote",
            ],
        ),
        (
            "host-queue",
            &["pr_opened", "batch_before_promote", "batch_after_promote"],
        ),
    ];
    let want: Vec<(&str, &str)> = want
        .iter()
        .flat_map(|(m, ps)| ps.iter().map(move |p| (*m, *p)))
        .collect();
    assert_eq!(
        GENERATED_CASES,
        want.as_slice(),
        "a case has no generated test"
    );
}
