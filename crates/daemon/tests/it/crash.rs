// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: signals, permission bits or unix sockets. Windows coverage comes with the later port tasks.

//! Crash injection (Part 23). The real `masond` is killed, uncleanly, at every
//! effect boundary on the way from queued to landed, then restarted. In every
//! case the task must still land, exactly once, with nothing lost and nothing
//! done twice. Plus real `kill -9` while an agent session and a test run are
//! in flight.

use crate::support;
use mason_core::*;
use mason_store::Store;
use serde_json::{json, Value};
use std::os::unix::process::ExitStatusExt;
use std::time::{Duration, Instant};
use support::*;

/// Every named boundary the happy path crosses (`@n` is the n-th time).
const POINTS: &[&str] = &[
    "after_append:TaskFiled",
    "after_append:Admitted",
    "job_started:Exploring",
    "accepted_persisted@1", // explore submission durable, the agent not yet told
    "before_event:Exploring",
    "after_append:StepSucceeded@1", // explore accepted, nothing after it has happened
    "job_started:Developing",
    "accepted_persisted@2", // develop submission durable, the agent not yet told
    "before_event:Developing",
    "after_append:StepSucceeded@2", // develop accepted
    "job_started:Testing",
    "before_event:Testing",
    "after_append:StepSucceeded@3", // tests green
    "job_started:Landing",
    "batch_formed", // a batch is recorded, nothing merged yet
    "batch_merged", // the integration branch holds the batch
    "land_after_fetch",
    "land_after_ff",
    "batch_verified",       // the suites passed over the union, nothing promoted
    "batch_before_promote", // folded and checked, the base not yet moved
    "batch_after_promote",  // the base moved, no verdict delivered
    "land_after_push",      // pushed to the remote, not yet recorded
    "land_before_event",    // same, after the landing call returned
    "after_append:StepSucceeded@4", // recorded as landed, cleanup not done
    "land_after_event",
];

fn died_of_sigkill(m: &mut Masond, secs: u64) -> Result<(), String> {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(st) = m.child.try_wait().map_err(|e| e.to_string())? {
            return if st.signal() == Some(9) {
                Ok(())
            } else {
                Err(format!("exited with {st} instead of being killed"))
            };
        }
        if Instant::now() > end {
            return Err("the injected crash never happened".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What must be true once a task has landed after a crash.
fn check_landed_exactly_once(s: &Scratch, task: u64) -> Result<(), String> {
    let log = s.origin_log();
    let n = log.iter().filter(|m| *m == "add hello").count();
    if n != 1 {
        return Err(format!("the commit is on the remote {n} times: {log:?}"));
    }
    // Stop the daemon, then read the event log it left.
    let store = Store::open(s.data_dir.join("store.db")).map_err(|e| e.to_string())?;
    store
        .verify()
        .map_err(|e| format!("log and projections disagree: {e}"))?;
    let kinds: Vec<String> = store
        .read_since(0, 10_000)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter_map(|e| {
            let k = format!("{:?}", e.event.kind);
            let ours = k.contains(&format!("TaskId({task})")) || k.starts_with("TaskFiled");
            ours.then(|| k.split([' ', '{']).next().unwrap_or("").to_string())
        })
        .collect();
    let want = [
        "TaskFiled",
        "Admitted",
        "StepSucceeded",
        "StepSucceeded",
        "StepSucceeded",
        "StepSucceeded",
    ];
    if kinds != want {
        return Err(format!(
            "the task's events are not exactly one pass through the graph: {kinds:?}"
        ));
    }
    let w = store.world().map_err(|e| e.to_string())?;
    let t = &w.tasks[&TaskId(task)];
    if t.landed != Some(LandedOutcome::Merged) || t.failures != 0 {
        return Err(format!(
            "wrong final state: {:?}, failures {}",
            t.landed, t.failures
        ));
    }
    if w.step_runs.values().any(|r| r.outcome.is_none()) {
        return Err("a step run was left open".into());
    }
    let bugs = store.bugs().map_err(|e| e.to_string())?;
    if !bugs.is_empty() {
        return Err(format!(
            "recovery should be a normal path, but bugs were filed: {bugs:?}"
        ));
    }
    Ok(())
}

fn crash_at(point: &str) -> Result<(), String> {
    let s = Scratch::new("test -f hello.txt", happy_script());
    let mut first = s.masond(&[], &[("MASON_CRASH_AT", point)]);
    // Some points are hit before the daemon answers anything; that is fine.
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(60)
        && first.child.try_wait().ok().flatten().is_none()
        && !s.mason(&["status", "--json"]).status.success()
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    // File the task. If the daemon dies mid-request the answer is lost, not the task.
    // A request the busy machine made fail before the daemon recorded anything is
    // repeated, or the injected crash would never be reached; once the daemon is
    // gone, or any task is recorded, it is not.
    let file_end = Instant::now() + Duration::from_secs(600);
    loop {
        let o = s.mason(&[
            "task",
            "add",
            "Add a hello file",
            "--body",
            "Create hello.txt.",
        ]);
        if o.status.success() || first.child.try_wait().ok().flatten().is_some() {
            break;
        }
        let listed: Value = serde_json::from_slice(&s.mason(&["task", "list", "--json"]).stdout)
            .unwrap_or(Value::Null);
        if listed["tasks"].as_array().is_some_and(|t| !t.is_empty()) {
            break;
        }
        if Instant::now() > file_end {
            return Err("the task could not be filed".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    died_of_sigkill(&mut first, 600)?;
    // Not dropped yet: dropping it would kill the step hosts that must survive.
    let _first = first;

    let mut second = s.masond(&[], &[]);
    let started = Instant::now();
    while !s.mason(&["status", "--json"]).status.success() {
        if Instant::now() - started > Duration::from_secs(240) {
            return Err("the restarted daemon never answered".into());
        }
        if let Some(st) = second.child.try_wait().map_err(|e| e.to_string())? {
            return Err(format!("the restarted daemon exited: {st}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // If the crash came before the task was recorded, the client simply files it again.
    let listed: Value = serde_json::from_str(&s.mason_ok(&["task", "list", "--json"]))
        .map_err(|e| e.to_string())?;
    if listed["tasks"].as_array().is_none_or(|t| t.is_empty()) {
        s.mason_ok(&[
            "task",
            "add",
            "Add a hello file",
            "--body",
            "Create hello.txt.",
        ]);
    }
    let end = Instant::now() + Duration::from_secs(600);
    loop {
        let o = s.mason(&["task", "show", "0", "--json"]);
        let v: Value = serde_json::from_slice(&o.stdout).unwrap_or(Value::Null);
        match v["state"].as_str() {
            Some("landed") => break,
            Some(st @ ("failed" | "canceled")) => {
                let mut logs = String::from_utf8_lossy(&s.mason(&["logs", "0"]).stdout).to_string();
                for h in mason_step_host::registry::Registry::new(s.data_dir.join("h"))
                    .scan()
                    .unwrap_or_default()
                {
                    logs.push_str(&format!(
                        "HOST {} state {:?} journal {} hb {:?}\n",
                        h.info.id, h.state, h.journal_len, h.last_heartbeat_ms
                    ));
                }
                for e in std::fs::read_dir(s.data_dir.join("h"))
                    .into_iter()
                    .flatten()
                    .flatten()
                {
                    logs.push_str(&format!("ENTRY {:?}\n", e.file_name()));
                }
                return Err(format!(
                    "the task ended {st} after the restart: {}\nLOGS:\n{logs}",
                    v["failure"]
                ));
            }
            _ => {}
        }
        if Instant::now() > end {
            return Err(format!("the task never landed after the restart: {v:#}"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // Cleanup after landing may be done by recovery: give it a moment, then look.
    let p = "mason/scratch/t0".to_string();
    let end = Instant::now() + Duration::from_secs(30);
    while mason_landing::git::branch_exists(&s.repo, &p) || s.data_dir.join("w/scratch/0").exists()
    {
        if Instant::now() > end {
            return Err("the landed task's branch or worktree was never cleaned up".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // Stop the daemon so the store can be opened, and check everything.
    drop(second);
    kill_hosts(&s.data_dir);
    check_landed_exactly_once(&s, 0)
}

/// One `#[test]` per crash point, so libtest runs each within its world limit and the shard
/// script can place them on different shards. `GENERATED` lists the same points.
macro_rules! crash_tests {
    ($($name:ident => $point:literal,)*) => {
        mod at {
            $(
                #[test]
                fn $name() {
                    if !crate::support::crash_sampled($point) {
                        return;
                    }
                    if let Err(e) = super::crash_at($point) {
                        panic!("{}: {e}", $point);
                    }
                }
            )*
        }
        const GENERATED: &[&str] = &[$($point),*];
    };
}

crash_tests! {
    after_append_taskfiled => "after_append:TaskFiled",
    after_append_admitted => "after_append:Admitted",
    job_started_exploring => "job_started:Exploring",
    accepted_persisted_1 => "accepted_persisted@1",
    before_event_exploring => "before_event:Exploring",
    after_append_stepsucceeded_1 => "after_append:StepSucceeded@1",
    job_started_developing => "job_started:Developing",
    accepted_persisted_2 => "accepted_persisted@2",
    before_event_developing => "before_event:Developing",
    after_append_stepsucceeded_2 => "after_append:StepSucceeded@2",
    job_started_testing => "job_started:Testing",
    before_event_testing => "before_event:Testing",
    after_append_stepsucceeded_3 => "after_append:StepSucceeded@3",
    job_started_landing => "job_started:Landing",
    batch_formed => "batch_formed",
    batch_merged => "batch_merged",
    land_after_fetch => "land_after_fetch",
    land_after_ff => "land_after_ff",
    batch_verified => "batch_verified",
    batch_before_promote => "batch_before_promote",
    batch_after_promote => "batch_after_promote",
    land_after_push => "land_after_push",
    land_before_event => "land_before_event",
    after_append_stepsucceeded_4 => "after_append:StepSucceeded@4",
    land_after_event => "land_after_event",
}

#[test]
fn every_crash_point_has_its_own_test() {
    assert_eq!(GENERATED, POINTS, "a crash point has no generated test");
}

/// A temporary gate directory; the loops waiting on it end when it is dropped.
fn gate_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("msgate")
        .tempdir_in("/tmp")
        .unwrap()
}

/// A develop step that commits, creates `gate/started`, stays mid-session until `gate/release`
/// exists (or the gate directory is gone), creates `gate/calling` right before it submits.
pub(crate) fn gated_develop_script(gate: &std::path::Path) -> Value {
    let wait = format!(
        "touch '{0}/started'; {1}; touch '{0}/calling'",
        gate.display(),
        orphans::blocking_loop(gate, &gate.join("release"), std::process::id(), "0.2")
    );
    json!({"steps": {"explore": [explore_turn()], "develop": [[
        {"sh": TASK_SCRIPT_COMMIT},
        {"sh": wait},
        {"call": {"tool": "submit_change", "args": {"summary": "done after a wait", "head": "$HEAD"}}}
    ]]}})
}

fn release(gate: &std::path::Path) {
    std::fs::write(gate.join("release"), "").unwrap();
}

fn running_hosts(s: &Scratch) -> Vec<mason_step_host::registry::HostStatus> {
    mason_step_host::registry::Registry::new(s.data_dir.join("h"))
        .scan()
        .unwrap()
        .into_iter()
        .filter(|h| h.state == mason_step_host::registry::HostState::Running)
        .collect()
}

/// The daemon dies with a question on disk but not yet recorded, and the agent ends its turn
/// as told. The restarted daemon must show that question, not remind the agent and fail it.
#[test]
fn a_question_asked_just_before_a_crash_reaches_the_owner_once() {
    let ask = json!({"call": {"tool": "ask", "args": {
        "ask": "Keep the old name?",
        "why": "The ticket does not say which name stays.",
        "options": [{"label": "Keep it", "recommended": true}, {"label": "Rename it"}]
    }}});
    // A reminded agent says nothing more, so a lost question would fail the step.
    let script = json!({"steps": {"explore": [[ask], [], []]}});
    let s = Scratch::new("test -f hello.txt", script);
    let mut first = s.masond(&[], &[("MASON_CRASH_AT", "asked_persisted")]);
    s.wait_daemon(&mut first);
    s.mason_ok(&["task", "add", "Ask a question"]);
    died_of_sigkill(&mut first, 600).unwrap();
    // Kept until the end: dropping it would kill the step hosts that must survive.
    let _first = first;

    let mut second = s.masond(&[], &[]);
    s.wait_daemon(&mut second);
    wait_for("the question or a failure", 240, || {
        let t = s.task_json(0);
        t["state"] == "failed" || t["state"] == "needs_attention"
    });
    let t = s.task_json(0);
    assert_eq!(t["state"], "needs_attention", "{t:#}");
    drop(second);
    kill_hosts(&s.data_dir);
    let store = Store::open(s.data_dir.join("store.db")).unwrap();
    store.verify().unwrap();
    let asked = store
        .read_since(0, 10_000)
        .unwrap()
        .into_iter()
        .filter(|e| matches!(e.event.kind, EventKind::QuestionAsked { .. }))
        .count();
    assert_eq!(asked, 1, "{t:#}");
    assert_eq!(store.world().unwrap().tasks[&TaskId(0)].failures, 0);
}

#[test]
fn kill_9_in_the_middle_of_an_agent_session_loses_nothing() {
    let gate = gate_dir();
    let s = Scratch::new("test -f hello.txt", gated_develop_script(gate.path()));
    let mut m = s.masond(&[], &[]);
    s.wait_daemon(&mut m);
    s.mason_ok(&["task", "add", "Slow develop"]);
    s.wait_task(0, "developing", 60);
    wait_for("the agent's commit", 30, || {
        mason_landing::git::commits_ahead(&s.repo, "origin/main", "mason/scratch/t0").unwrap_or(0)
            >= 1
    });

    wait_for("the agent's step host to be running", 60, || {
        !running_hosts(&s).is_empty()
    });
    wait_for("the agent to be mid-session", 60, || {
        gate.path().join("started").exists()
    });

    // kill -9 the daemon while the agent is mid-session.
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(m.child.id() as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    let _ = m.child.wait();
    let hosts = running_hosts(&s);
    assert!(
        !hosts.is_empty(),
        "the agent's step host must outlive the daemon"
    );
    assert!(hosts
        .iter()
        .all(|h| mason_step_host::registry::pid_alive(h.info.host_pid)));

    // A second death straight after a restart, before it has finished recovering.
    let mut m2 = s.masond(&[], &[]);
    s.wait_daemon(&mut m2);
    // Recovery has begun once the restarted daemon reports the task developing again with its
    // step host still running.
    s.wait_task(0, "developing", 60);
    wait_for(
        "the step host to be running under the restarted daemon",
        60,
        || !running_hosts(&s).is_empty(),
    );
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(m2.child.id() as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    let _ = m2.child.wait();

    let mut m3 = s.masond(&[], &[]);
    s.wait_daemon(&mut m3);
    release(gate.path());
    s.wait_task(0, "landed", 240);
    let log = s.origin_log();
    assert_eq!(
        log.iter().filter(|m| *m == "add hello").count(),
        1,
        "{log:?}"
    );
    let t = s.task_json(0);
    // One develop step run, however many times the daemon died: the same session carried on.
    let develops = t["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["step"] == "developing")
        .count();
    assert_eq!(develops, 1, "{t:#}");
    drop(m3);
    kill_hosts(&s.data_dir);
    let store = Store::open(s.data_dir.join("store.db")).unwrap();
    store.verify().unwrap();
    assert!(
        store.bugs().unwrap().is_empty(),
        "{:?}",
        store.bugs().unwrap()
    );
}

#[test]
fn a_recovered_develop_step_keeps_its_tree_when_the_base_moved() {
    let gate = gate_dir();
    let s = Scratch::new("test -f hello.txt", gated_develop_script(gate.path()));
    let mut m = s.masond(&[], &[]);
    s.wait_daemon(&mut m);
    s.mason_ok(&["task", "add", "Slow develop"]);
    s.wait_task(0, "developing", 60);
    wait_for("the agent's commit", 30, || {
        mason_landing::git::commits_ahead(&s.repo, "origin/main", "mason/scratch/t0").unwrap_or(0)
            >= 1
    });
    wait_for("the agent's step host to be running", 60, || {
        !running_hosts(&s).is_empty()
    });
    let head = |s: &Scratch| sh(&s.repo, &["rev-parse", "mason/scratch/t0"]);
    let before = head(&s);
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(m.child.id() as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    let _ = m.child.wait();
    s.push_files(&[("moved.txt", "develop moved\n")], "develop moves");

    let mut m2 = s.masond(&[], &[]);
    s.wait_daemon(&mut m2);
    s.wait_task(0, "developing", 60);
    fn resumed(dir: &std::path::Path) -> bool {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return false;
        };
        rd.flatten().any(|e| {
            let p = e.path();
            if p.is_dir() {
                return resumed(&p);
            }
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("progress-") && n.ends_with(".jsonl"))
                && std::fs::read_to_string(&p).is_ok_and(|t| t.contains("resumed after a restart"))
        })
    }
    wait_for("the recovered step to say it resumed", 60, || {
        resumed(&s.data_dir)
    });
    assert_eq!(head(&s), before, "a recovered step must keep its HEAD");
    drop(m2);
    kill_hosts(&s.data_dir);
}

#[test]
fn kill_9_in_the_middle_of_a_test_run_loses_nothing() {
    // The test command takes a few seconds; the daemon dies while it runs.
    let gate = gate_dir();
    let wait = orphans::blocking_loop(
        gate.path(),
        &gate.path().join("release"),
        std::process::id(),
        "0.2",
    );
    let s = Scratch::new(&format!("{wait}; test -f hello.txt"), happy_script());
    let mut m = s.masond(&[], &[]);
    s.wait_daemon(&mut m);
    s.mason_ok(&["task", "add", "Slow tests"]);
    s.wait_task(0, "testing", 60);
    wait_for("the test host", 20, || {
        running_hosts(&s)
            .iter()
            .any(|h| h.info.id.ends_with("-test"))
    });
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(m.child.id() as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    let _ = m.child.wait();
    assert!(
        running_hosts(&s)
            .iter()
            .any(|h| h.info.id.ends_with("-test")),
        "the test run survives the daemon"
    );

    let mut m2 = s.masond(&[], &[]);
    s.wait_daemon(&mut m2);
    release(gate.path());
    s.wait_task(0, "landed", 120);
    let t = s.task_json(0);
    let tests = t["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["step"] == "testing")
        .count();
    assert_eq!(
        tests, 1,
        "the same test run was reattached, not repeated: {t:#}"
    );
    assert_eq!(
        s.origin_log().iter().filter(|m| *m == "add hello").count(),
        1
    );
}

#[test]
fn a_task_that_finished_while_the_daemon_was_down_is_picked_up_on_restart() {
    // The agent finishes its work and submits while nobody is listening; it waits (retrying)
    // for the daemon, and the session resumes the moment a new daemon is up.
    let gate = gate_dir();
    let s = Scratch::new("test -f hello.txt", gated_develop_script(gate.path()));
    let mut m = s.masond(&[], &[]);
    s.wait_daemon(&mut m);
    s.mason_ok(&["task", "add", "Finishes while down"]);
    s.wait_task(0, "developing", 60);
    wait_for("the agent to be mid-session", 60, || {
        gate.path().join("started").exists()
    });
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(m.child.id() as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    let _ = m.child.wait();
    // The agent finishes its work while nobody listens: wait until it is about to submit.
    release(gate.path());
    wait_for("the agent to reach its submission", 60, || {
        gate.path().join("calling").exists()
    });
    let mut m2 = s.masond(&[], &[]);
    s.wait_daemon(&mut m2);
    s.wait_task(0, "landed", 120);
    assert_eq!(
        s.origin_log().iter().filter(|m| *m == "add hello").count(),
        1
    );
}
