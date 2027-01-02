// SPDX-License-Identifier: GPL-3.0-or-later

//! What a health session can see of slots, relays and pushes (decision 4806): `slot_state`,
//! the note for a wait behind a live holder inside its time, `node_state`'s relay line and
//! `batch_state`'s push line.

use crate::support::*;
use mason_daemon::daemon::now_ms;
use mason_daemon::{health, statetools};
use std::collections::BTreeMap;
use std::sync::Arc;

const MIN: u64 = 60_000;

fn one_compile() -> BTreeMap<String, u32> {
    BTreeMap::from([("jvm-build".to_string(), 1)])
}

/// A daemon with one `jvm-build` slot and no task of its own.
fn world() -> (Scratch, Arc<mason_daemon::Daemon>) {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    let d = s.start_with(|_| {});
    d.broker.set_limit("jvm-build", 1).unwrap();
    (s, d)
}

#[test]
fn slot_state_names_a_live_interactive_holder_and_its_command() {
    let (_s, d) = world();
    let holder = d.broker.lease_open_from(
        "interactive gradle",
        &one_compile(),
        None,
        Some(60 * MIN),
        Some("person"),
    );
    // This test's own process: alive, with a command line of its own.
    d.broker.lease_set_pid(holder.id, std::process::id());
    d.broker.lease_set_origin(holder.id, "/work/app");
    d.broker.lease_open("the next one", &one_compile());
    d.broker.lease_open("and another", &one_compile());
    let out = statetools::answer(
        &d,
        "slot_state",
        &serde_json::json!({"resource": "jvm-build"}),
    )
    .unwrap();
    assert!(
        out.contains("\"interactive gradle\" (no task or batch) holds jvm-build=1"),
        "{out}"
    );
    assert!(
        out.contains(&format!("pid {}: alive", std::process::id())),
        "{out}"
    );
    let command = out
        .lines()
        .find_map(|l| l.trim().strip_prefix("command: "))
        .expect("the command line");
    assert!(
        !command.is_empty() && command.chars().count() <= 200,
        "{command}"
    );
    assert!(out.contains("interactive, started by /work/app"), "{out}");
    let (first, second) = (
        out.find("1. \"the next one\"").expect("first waiter"),
        out.find("2. \"and another\"").expect("second waiter"),
    );
    assert!(first < second, "{out}");
    let other = statetools::answer(
        &d,
        "slot_state",
        &serde_json::json!({"resource": "nothing"}),
    )
    .unwrap();
    assert!(!other.contains("gradle"), "{other}");
}

#[test]
fn a_wait_behind_a_live_holder_inside_its_time_is_a_note_not_a_finding() {
    // A developing task held at a gate, whose step then wants the slot too.
    let (_s, d, task, _g) = crate::health::world(serde_json::json!([]));
    d.broker.set_limit("jvm-build", 1).unwrap();
    // The holder is expected to take far longer than the clock below advances.
    let holder =
        d.broker
            .lease_open_expecting("long build", &one_compile(), None, Some(1000 * 60 * MIN));
    d.broker.lease_set_pid(holder, std::process::id());
    // The step's own lease first: a later one would replace the request below as the task's.
    wait_for("the step's own lease", 60, || {
        d.broker
            .slot_view(now_ms())
            .0
            .iter()
            .any(|h| h.task == Some(task.0) && h.daemon_held)
    });
    // The task waits on the request the broker holds for its step.
    let b = d.broker.clone();
    let asking = std::thread::spawn(move || {
        let needs = mason_daemon::sched::needs_of(&one_compile(), None);
        let rank = mason_scheduler::Rank::new(false, 0, 3, now_ms(), task.0, false);
        let got = b.acquire(task, "the step", rank, needs, &|| true, &mut |_| {});
        drop(got);
    });
    wait_for("the step's wait", 60, || {
        d.broker.waits_holders().contains_key(&task)
    });
    let key = |prefix: &str| format!("{prefix}:{}", task.0);
    let later = now_ms() + 5 * 60 * MIN;
    let (_facts, findings) = health::report(&d, later);
    let note = findings
        .iter()
        .find(|f| f.key == key("wait-held"))
        .unwrap_or_else(|| panic!("{findings:?}"));
    assert_eq!(note.severity, mason_core::health::Severity::Note);
    assert!(
        findings.iter().all(|f| f.key != key("stuck:wait")),
        "{findings:?}"
    );
    // Past its measured time the same wait is a finding again.
    let (_facts, findings) = health::report(&d, now_ms() + 2000 * 60 * MIN);
    assert!(
        findings.iter().any(|f| f.key == key("stuck:wait")),
        "{findings:?}"
    );
    d.broker.lease_close(holder);
    asking.join().unwrap();
}

#[test]
fn node_state_says_whether_the_relay_answers() {
    let (_s, d) = world();
    let relay = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let up = relay.local_addr().unwrap().port();
    let down = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    // A seeded node is reached at 127.0.0.1, as one behind a relay is.
    d.nodes
        .seed_at("a", "relayed", up, "fp", serde_json::json!({}));
    d.nodes
        .seed_at("b", "dead", down, "fp", serde_json::json!({}));
    let ask = |name: &str| {
        statetools::answer(&d, "node_state", &serde_json::json!({"name": name})).unwrap()
    };
    let out = ask("relayed");
    assert!(
        out.contains(&format!(
            "a local relay at 127.0.0.1:{up}; the relay answers"
        )),
        "{out}"
    );
    let out = ask("dead");
    assert!(out.contains("the relay does not answer"), "{out}");
}

#[test]
fn batch_state_says_whether_a_push_runs_for_a_promoting_batch() {
    let (_s, d) = world();
    let pid = d.project_id_by_name("scratch").unwrap();
    let project = d.project(pid).unwrap().id.clone();
    let base = d.project(pid).unwrap().base.clone();
    let batch = d.store.add_batch(&project, "1", now_ms()).unwrap();
    d.store
        .set_batch(batch, "promoting", "", "", "", "", false, now_ms())
        .unwrap();
    let ask = || statetools::answer(&d, "batch_state", &serde_json::json!({"id": batch})).unwrap();
    assert!(ask().contains("git push: none running"), "{}", ask());
    // A stand-in named `git` that stays up: a child of this process, as the daemon's git is.
    let dir = tempfile::tempdir().unwrap();
    let git = dir.path().join("git");
    std::fs::write(&git, "while [ -d \"${0%/*}\" ]; do sleep 0.1; done\n").unwrap();
    let mut child = std::process::Command::new("/bin/sh")
        .arg(&git)
        .args(["push", "--porcelain", "--", "origin"])
        .arg(format!("abc:refs/heads/{base}"))
        .spawn()
        .unwrap();
    let running = format!("git push: running (pid {})", child.id());
    let running = running.trim_end_matches(')');
    wait_for("the push in the process table", 60, || {
        ask().contains(running)
    });
    let _ = child.kill();
    let _ = child.wait();
}
