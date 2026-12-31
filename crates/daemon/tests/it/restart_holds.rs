// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: signals, permission bits or unix sockets. Windows coverage comes with the later port tasks.

//! A test step's command that keeps running under its host across a daemon restart is counted
//! by the new daemon and handed to the step recovered for it, not queued again beside it
//! (#2399); and it is stopped at its limit even while its recovered job waits for a lease.
//! Nothing here asserts a time: the commands end when the test says so or when the daemon's
//! watchdog stops them.

use crate::support;
use mason_step_host::registry::{write_kv, ExitRecord, HostInfo};
use serde_json::Value;
use std::path::{Path, PathBuf};
use support::*;

/// A test step that holds the one `compile` slot while its command runs.
const DEF: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { compile = 1 }
max_rounds = 3
on_red = "develop"
next = "land"

[step.land]
type = "landing"
category = "landing"

[resource.compile]
count = 1
"#;

fn kill9(m: &mut Masond) {
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(m.child.id() as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    let _ = m.child.wait();
}

/// A world whose one compile slot is the only thing the test steps contend for, and whose test
/// command waits for the file `gate` to exist.
fn world(gate: &Path, extra_project: &str) -> Scratch {
    let s = Scratch::new(&crate::support::gate_loop(gate, "0.1"), unique_script());
    std::fs::write(
        s.config_dir.join("resources.toml"),
        "[machine]\ncompile = 1\n",
    )
    .unwrap();
    if !extra_project.is_empty() {
        let p = s.config_dir.join("projects/scratch.toml");
        let t = std::fs::read_to_string(&p).unwrap();
        std::fs::write(&p, t.replace("test_timeout_s = 60", extra_project)).unwrap();
    }
    s.push_files(&[(".mason/mason.toml", DEF)], "definition");
    s
}

/// The running test-step host of a task, once there is one.
fn test_host(s: &Scratch, task: u64) -> Option<PathBuf> {
    let prefix = format!("t{task}r");
    for e in std::fs::read_dir(s.data_dir.join("h"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let id = e.file_name().to_string_lossy().to_string();
        if id.starts_with(&prefix) && id.contains("-test") && HostInfo::read(&e.path()).is_ok() {
            return Some(e.path());
        }
    }
    None
}

fn resources(s: &Scratch) -> Value {
    serde_json::from_str(&s.mason_ok(&["resources", "--json"])).unwrap()
}

fn labelled(v: &Value, list: &str, what: &str) -> usize {
    v[list]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["label"].as_str().is_some_and(|l| l.contains(what)))
        .count()
}

fn compile_used(v: &Value) -> u64 {
    v["resources"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|r| r["name"] == "compile")
        .and_then(|r| r["used"].as_u64())
        .unwrap_or(0)
}

#[test]
fn a_surviving_test_command_keeps_its_units_and_its_recovered_step_takes_them_over() {
    let gate = tempfile::tempdir().unwrap();
    let gate = gate.path().join("go");
    let s = world(&gate, "");
    let mut m = s.masond(&[], &[]);
    s.wait_daemon(&mut m);
    s.mason_ok(&["task", "add", "First"]);
    s.wait_task(0, "testing", 60);
    wait_for("the first test host", 60, || test_host(&s, 0).is_some());
    let dir = test_host(&s, 0).unwrap();
    // The host recorded what it holds and whose it is. Its host.kv is readable before its
    // holds.kv is written, so wait for the record rather than reading it at once.
    wait_for("the host to write its holds", 60, || {
        mason_daemon::hostholds::read(&dir).is_some()
    });
    let hold = mason_daemon::hostholds::read(&dir).expect("the host wrote its holds");
    assert_eq!(hold.uses.get("compile"), Some(&1), "{hold:?}");
    assert_eq!(hold.task, Some(0));
    assert!(hold.run.is_some() && hold.limit_s.is_some(), "{hold:?}");
    kill9(&mut m);
    assert!(ExitRecord::read(&dir).is_err(), "the host must still run");

    let mut m2 = s.masond(&[], &[]);
    s.wait_daemon(&mut m2);
    s.mason_ok(&["task", "add", "Second"]);
    wait_for("the second task to wait for the slot", 120, || {
        labelled(&resources(&s), "waiting", "#1") == 1
    });
    // Whatever stage the first step's recovery is at, its command's slot is counted once and
    // belongs to it, and the second task has not been given the slot.
    let v = resources(&s);
    assert_eq!(compile_used(&v), 1, "{v}");
    assert_eq!(labelled(&v, "holders", "#0"), 1, "{v}");
    assert_eq!(labelled(&v, "holders", "#1"), 0, "{v}");
    assert!(
        test_host(&s, 1).is_none(),
        "the second task ran its command"
    );
    assert!(ExitRecord::read(&dir).is_err());

    // The command ends: the first step completes, and the second is granted the slot.
    std::fs::write(&gate, "").unwrap();
    wait_for("the first host to end", 60, || {
        ExitRecord::read(&dir).is_ok()
    });
    wait_for("the second task to be granted", 120, || {
        test_host(&s, 1).is_some()
    });
    s.wait_task(0, "landed", 120);
    s.wait_task(1, "landed", 120);
    drop(m2);
}

#[test]
fn a_surviving_command_is_stopped_at_its_limit_while_its_recovered_job_is_still_queued() {
    // The gate never opens: only the daemon's watchdog can end the command.
    let gate = tempfile::tempdir().unwrap();
    let gate = gate.path().join("never");
    let s = world(&gate, "test_timeout_s = 20");
    let mut m = s.masond(&[], &[]);
    s.wait_daemon(&mut m);
    s.mason_ok(&["task", "add", "Hangs"]);
    wait_for("the test host", 60, || test_host(&s, 0).is_some());
    let dir = test_host(&s, 0).unwrap();
    wait_for("the host to write its holds", 60, || {
        mason_daemon::hostholds::read(&dir).is_some()
    });
    let hold = mason_daemon::hostholds::read(&dir).unwrap();
    kill9(&mut m);
    assert!(ExitRecord::read(&dir).is_err(), "the host must still run");

    // Make the record one the new daemon cannot hand to the step (it names no units), and let
    // another command, a live process under a host of its own, hold the one compile slot: the
    // recovered job stays queued for the whole life of the command.
    write_kv(
        &dir.join("holds.kv"),
        &[
            ("label", hold.label.clone()),
            ("uses", String::new()),
            ("task", "0".to_string()),
            ("run", hold.run.unwrap().to_string()),
            ("step", hold.step.clone().unwrap_or_default()),
            ("limit_s", hold.limit_s.unwrap().to_string()),
        ],
    )
    .unwrap();
    let mut other = std::process::Command::new("sleep")
        .arg("600")
        .spawn()
        .unwrap();
    let rival = s.data_dir.join("h").join("rival");
    std::fs::create_dir_all(&rival).unwrap();
    write_kv(
        &rival.join("host.kv"),
        &[
            ("id", "rival".to_string()),
            ("host_pid", other.id().to_string()),
            ("child_pid", other.id().to_string()),
            ("sock", rival.join("sock").display().to_string()),
            ("started_ms", "1".to_string()),
            ("heartbeat_ms", "1".to_string()),
        ],
    )
    .unwrap();
    write_kv(
        &rival.join("holds.kv"),
        &[
            ("label", "rival".to_string()),
            ("uses", "compile=1".to_string()),
        ],
    )
    .unwrap();

    let mut m2 = s.masond(&[], &[]);
    s.wait_daemon(&mut m2);
    wait_for("the host to be stopped", 120, || {
        ExitRecord::read(&dir).is_ok()
    });
    let rec = ExitRecord::read(&dir).unwrap();
    assert!(rec.signal != 0, "the command ended by itself: {rec:?}");
    // The job has no lease: the rival still holds the slot. The new daemon can stop the command
    // before the recovered job's thread has asked for one, so wait for the request.
    wait_for("the recovered job to be queued", 60, || {
        labelled(&resources(&s), "waiting", "#0") == 1
    });
    let v = resources(&s);
    assert_eq!(labelled(&v, "waiting", "#0"), 1, "{v}");
    assert_eq!(labelled(&v, "holders", "#0"), 0, "{v}");
    let _ = other.kill();
    let _ = other.wait();
    drop(m2);
}
