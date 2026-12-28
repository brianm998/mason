// SPDX-License-Identifier: GPL-3.0-or-later
//! How many git processes a fixed piece of work starts, against a recorded budget (s901864).
//! Launches were once the largest source of system CPU on a busy machine, and reductions
//! crept back because nothing failed when the number grew.
//!
//! **What is counted:** every git process whose trace2 session is its own, so one the daemon,
//! an agent or a script started. A git that git itself starts (`upload-pack`, `receive-pack`,
//! `index-pack`, ...) is left out: how many there are depends on git's version and on the
//! state of the repository, not on MASON. The daemon's answers from ref files and from memory
//! start nothing and count nothing. A process whose environment was cleared without
//! `GIT_TRACE2_EVENT` (a command step, a check) is not seen.
//!
//! **How:** `GIT_TRACE2_EVENT` names a directory, git writes one file per process into it.
//! The variable is process-wide, so the scenarios run in a child of this test binary that
//! runs nothing else, which also gives the daemon's process-wide caches a cold start.
//!
//! **When a rise is intended:** change [`LANDING`] or [`IDLE`] to the numbers the failure
//! prints (measure a few times first) and say in the commit why the launches are needed. After
//! a reduction, lower them the same way, or the saving can creep back.
//!
//! **Headroom:** none is needed for variation: 33 runs on 2026-12-26, 24 of them six at a
//! time on a machine with a load average above 20, counted the same every time. The few
//! allowed below are for a change that adds a launch or two for a good reason.
#![cfg(unix)]

use crate::support;
use mason_core::State;
use mason_daemon::daemon::Daemon;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::*;

/// The budget of one scenario: launches per subcommand, as measured.
struct Budget {
    name: &'static str,
    /// Allowed over the sum of `per_subcommand` in all.
    total_headroom: u32,
    /// Allowed over each subcommand's number. A subcommand not listed may use it too.
    each_headroom: u32,
    per_subcommand: &'static [(&'static str, u32)],
}

/// Daemon start, one task from queued to landed, and the daemon gone quiet again.
const LANDING: Budget = Budget {
    name: "one task from queued to landed",
    total_headroom: 4,
    each_headroom: 2,
    per_subcommand: &[
        ("add", 2),
        ("branch", 2),
        ("checkout", 2),
        ("clean", 1),
        ("commit", 1),
        ("commit-tree", 1),
        ("config", 2),
        ("diff", 18),
        ("fetch", 10),
        ("for-each-ref", 2),
        ("ls-tree", 10),
        ("merge", 2),
        ("merge-base", 8),
        ("merge-tree", 1),
        ("push", 1),
        ("read-tree", 1),
        ("remote", 1),
        ("reset", 1),
        ("rev-list", 3),
        ("rev-parse", 6),
        ("show", 5),
        ("status", 5),
        ("update-ref", 1),
        ("worktree", 8),
        ("write-tree", 1),
    ],
};

/// [`IDLE_ROUNDS`] rounds of the periodic passes, with the one task landed and nothing to do:
/// a fetch a round, and nothing else that repeats. A launch added to a pass shows ten times.
const IDLE: Budget = Budget {
    name: "idle periodic passes",
    total_headroom: 2,
    each_headroom: 2,
    per_subcommand: &[("fetch", 10), ("ls-tree", 1)],
};

const IDLE_ROUNDS: u32 = 10;

/// Set for the child: the directory the traces go to.
const CHILD: &str = "MASON_GIT_LAUNCH_CHILD_DIR";
/// How long no new git may have started before the daemon is taken to be done. Too short
/// only counts too few, which cannot fail the test.
const QUIET: Duration = Duration::from_secs(3);

type Counts = BTreeMap<String, u32>;

#[test]
fn git_launches_stay_within_budget() {
    let traces = tempfile::tempdir().unwrap();
    let out = traces.path().join("counts.json");
    let dir = traces.path().join("trace");
    std::fs::create_dir(&dir).unwrap();
    let log = traces.path().join("child.log");
    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "git_launch_budget::scenarios_child",
        "--exact",
        "--nocapture",
    ])
    .env(CHILD, traces.path())
    .env("GIT_TRACE2_EVENT", &dir)
    .env_remove("GIT_TRACE2_PARENT_SID")
    // A stand-in git is asked everything: the counts would be another program's.
    .env_remove("MASON_GIT")
    .stdout(std::fs::File::create(&log).unwrap())
    .stderr(std::fs::File::options().append(true).open(&log).unwrap());
    let mut child = GroupChild::spawn(&mut cmd).unwrap();
    let mut status = None;
    wait_for("the scenarios to end", 900, || {
        status = child.try_wait().unwrap();
        status.is_some()
    });
    let said = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(status.unwrap().success(), "the scenarios failed:\n{said}");
    let counts: Vec<Counts> = serde_json::from_slice(&std::fs::read(&out).unwrap_or_default())
        .unwrap_or_else(|e| panic!("no counts ({e}):\n{said}"));
    for l in said.lines().filter(|l| l.starts_with("git launch:")) {
        println!("{l}");
    }
    // Without traces nothing would be over budget, whatever was started.
    for (b, c) in [&LANDING, &IDLE].iter().zip(&counts) {
        assert!(
            c.contains_key("fetch"),
            "{}: no git was traced: {c:?}",
            b.name
        );
    }
    // Shown with `--nocapture`: what to copy into the budgets.
    for (b, c) in [&LANDING, &IDLE].iter().zip(&counts) {
        println!(
            "git launches, {}: {} {c:?}",
            b.name,
            c.values().sum::<u32>()
        );
    }
    let over: Vec<String> = [&LANDING, &IDLE]
        .iter()
        .zip(&counts)
        .filter_map(|(b, c)| over_budget(b, c))
        .collect();
    assert!(over.is_empty(), "{}", over.join("\n"));
}

/// Why `got` is over `b`, if it is.
fn over_budget(b: &Budget, got: &Counts) -> Option<String> {
    let allowed: Counts = b
        .per_subcommand
        .iter()
        .map(|(k, n)| (k.to_string(), *n))
        .collect();
    let want: u32 = allowed.values().sum();
    let total: u32 = got.values().sum();
    let grew: Vec<String> = got
        .iter()
        .filter(|(k, n)| **n > allowed.get(*k).copied().unwrap_or(0))
        .map(|(k, n)| format!("  {k}: {} -> {n}", allowed.get(k).copied().unwrap_or(0)))
        .collect();
    let one_over = got
        .iter()
        .any(|(k, n)| *n > allowed.get(k).copied().unwrap_or(0) + b.each_headroom);
    if total <= want + b.total_headroom && !one_over {
        return None;
    }
    Some(format!(
        "{}: {total} git launches, budget {want} (+{}). These subcommands grew (budget -> now):\n{}\n\
         Every launch costs system CPU in each daemon and test: answer from the ref files or \
         from an answer already held (`mason_landing::git::run`, `crates/landing/src/reads.rs`), \
         or ask once for several things. `mason status` names the call sites of a running daemon; \
         run this test with MASON_GIT_LAUNCH_ARGS=1 to print each command. If the launches are \
         needed, raise the budget in crates/daemon/tests/it/git_launch_budget.rs and say why.",
        b.name,
        b.total_headroom,
        grew.join("\n"),
    ))
}

#[test]
fn a_grown_subcommand_is_named_and_growth_within_the_headroom_passes() {
    const B: Budget = Budget {
        name: "sample",
        total_headroom: 2,
        each_headroom: 1,
        per_subcommand: &[("fetch", 2), ("rev-parse", 5)],
    };
    let c = |v: &[(&str, u32)]| -> Counts { v.iter().map(|(k, n)| (k.to_string(), *n)).collect() };
    assert_eq!(over_budget(&B, &c(&[("fetch", 3), ("rev-parse", 6)])), None);
    let e = over_budget(&B, &c(&[("fetch", 2), ("rev-parse", 7)])).unwrap();
    assert!(
        e.contains("rev-parse: 5 -> 7") && !e.contains("fetch:"),
        "{e}"
    );
    let e = over_budget(&B, &c(&[("fetch", 3), ("rev-parse", 6), ("log", 1)])).unwrap();
    assert!(e.contains("log: 0 -> 1"), "{e}");
}

/// The scenarios, when [`git_launches_stay_within_budget`] runs this binary for them; nothing
/// otherwise.
#[test]
fn scenarios_child() {
    let Some(base) = std::env::var_os(CHILD).map(PathBuf::from) else {
        return;
    };
    let traces = base.join("trace");
    let s = Scratch::new("true", happy_script());
    // The agent's environment is an allow list; the project's own entries are added to it.
    // `[agent_env]` is the last table of the file.
    let file = s.config_dir.join("projects/scratch.toml");
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str(&format!("GIT_TRACE2_EVENT = \"{}\"\n", traces.display()));
    std::fs::write(&file, text).unwrap();

    // Without the starting repositories' own git.
    let before = files(&traces);
    let d = s.start_with(|c| {
        // No pass of its own: the ones counted are called here, so a slow machine counts
        // the same as a fast one.
        let never = Duration::from_secs(3600);
        c.reload_interval = never;
        c.fetch_interval = never;
        c.sweep_interval = never;
        c.debt_interval = never;
        c.attention_interval = never;
        c.base_red_poll = never;
        c.auto_retry_tick = never;
        c.schedule_tick = never;
        c.introspect_interval = never;
    });
    let t = file_task(&d, "say hello");
    wait_state(&d, t, State::Landed, 600);
    settle(&d, &traces);
    let landing = count(&traces, &before);

    let before = files(&traces);
    for _ in 0..IDLE_ROUNDS {
        d.watch_definitions(true);
        d.admit();
        mason_daemon::sweep::sweep_once(&d);
        mason_daemon::redwatch::pass(&d);
        mason_daemon::outside_push::pass(&d);
        mason_daemon::attention::alert_pass(&d);
    }
    settle(&d, &traces);
    let idle = count(&traces, &before);
    std::fs::write(
        base.join("counts.json"),
        serde_json::to_vec(&[landing, idle]).unwrap(),
    )
    .unwrap();
}

/// Wait until no step is running and no git has started for [`QUIET`].
fn settle(d: &Arc<Daemon>, traces: &Path) {
    let mut seen = 0;
    let mut since = Instant::now();
    wait_for("the daemon to go quiet", 600, || {
        let n = files(traces).len();
        if n != seen || d.job_count() > 0 {
            seen = n;
            since = Instant::now();
        }
        since.elapsed() >= QUIET
    });
}

fn files(dir: &Path) -> BTreeSet<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect()
}

/// The launches traced since `before`, by subcommand.
fn count(dir: &Path, before: &BTreeSet<PathBuf>) -> Counts {
    let show = std::env::var_os("MASON_GIT_LAUNCH_ARGS").is_some();
    let mut out = Counts::new();
    for f in files(dir).difference(before) {
        let text = std::fs::read_to_string(f).unwrap_or_default();
        let events: Vec<Value> = text
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        // git started by git carries its parent's session id before a slash.
        let nested = events
            .first()
            .and_then(|e| e["sid"].as_str())
            .is_some_and(|sid| sid.contains('/'));
        if nested {
            continue;
        }
        let name = events
            .iter()
            .find(|e| e["event"] == "cmd_name")
            .and_then(|e| e["name"].as_str())
            // `git --version` and the like name no command.
            .unwrap_or("(none)");
        if show {
            let argv = events.iter().find(|e| e["event"] == "start");
            println!(
                "git launch: {name} {}",
                argv.map_or(&Value::Null, |e| &e["argv"])
            );
        }
        *out.entry(name.to_string()).or_default() += 1;
    }
    out
}
