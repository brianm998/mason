// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! A step host that dies without running its stop path leaves its command's descendants running
//! under launchd. The daemon, finding the host gone, stops what the host recorded for that step
//! (task 3544), and only that: not another step's processes, not a reused pid.

use crate::support;
use mason_platform::process::{is_alive, read_table, ProcEntry};
use mason_step_host::client::{collect_to_file, ClientError};
use mason_step_host::launcher::{spawn_host, SpawnOptions};
use mason_step_host::registry::{read_tree, reap_leftovers, write_kv};
use std::path::Path;
use std::time::{Duration, Instant};

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A step whose command starts a gate loop in a session of its own (as a test runner's
/// fixtures do). Returns the host pid and the loop's pid.
fn start_step(root: &Path, id: &str, work: &Path) -> (u32, u32) {
    let pidf = work.join(format!("{id}.pid"));
    let gate = work.join(format!("{id}.gate"));
    let inner = format!(
        "echo $$ > {}; while [ ! -f {} ]; do sleep 0.05; done",
        pidf.display(),
        gate.display()
    );
    let script = format!(
        "perl -MPOSIX -e 'my $p=fork; if(!$p){{POSIX::setsid(); exec \"sh\",\"-c\",$ARGV[0]}} waitpid($p,0)' '{inner}'"
    );
    let info = spawn_host(&SpawnOptions {
        host_bin: support::bin("mason-step-host", "step-host"),
        root: root.to_path_buf(),
        id: id.to_string(),
        cmd: vec!["sh".into(), "-c".into(), script],
        cwd: None,
        env: vec![],
        clear_env: false,
        stdin: None,
        linger: Duration::from_secs(60),
        heartbeat: Duration::from_millis(100),
    })
    .unwrap();
    wait_until("the gate loop to start", || pidf.exists());
    let mut pid = 0;
    wait_until("its pid", || {
        pid = std::fs::read_to_string(&pidf)
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or(0);
        pid != 0
    });
    wait_until("the host to record the loop", || {
        read_tree(&root.join(id)).iter().any(|e| e.pid == pid)
    });
    (info.host_pid, pid)
}

#[test]
fn a_dead_hosts_descendants_are_stopped() {
    let root = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let hosts = root.path().join("h");
    let (host_a, loop_a) = start_step(&hosts, "a", work.path());
    let (host_b, loop_b) = start_step(&hosts, "b", work.path());
    assert!(is_alive(loop_a) && is_alive(loop_b));

    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(host_a as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    wait_until("host a to die", || {
        !is_alive(host_a) || mason_step_host::registry::is_zombie(host_a)
    });

    // The daemon collecting the lost step finds the host gone, then reaps it.
    let dir = hosts.join("a");
    let r = collect_to_file(&dir, &dir.join("rx"), &dir.join("ex"));
    assert!(matches!(r, Err(ClientError::HostLost { .. })), "{r:?}");
    mason_step_host::registry::reap_dir_by(&dir, "test");
    wait_until("a's loop to be gone", || {
        !is_alive(loop_a) || mason_step_host::registry::is_zombie(loop_a)
    });
    assert!(is_alive(loop_b), "another step's loop is untouched");
    assert!(is_alive(host_b), "so is its live host");

    // Clean up b: open its gate, and let its host's own stop path run.
    std::fs::write(work.path().join("b.gate"), "").unwrap();
    mason_step_host::client::stop_or_reap(&hosts.join("b"), 500, "test");
}

#[test]
fn a_reused_pid_is_not_signalled() {
    let work = tempfile::tempdir().unwrap();
    // A host that is gone: a process that has exited and been reaped.
    let mut gone = std::process::Command::new("true").spawn().unwrap();
    let dead = gone.id();
    gone.wait().unwrap();

    let mut keep = std::process::Command::new("sleep")
        .arg("300")
        .spawn()
        .unwrap();
    let mut victim = std::process::Command::new("sleep")
        .arg("300")
        .spawn()
        .unwrap();
    let table = read_table();
    let entry = |pid: u32, start: Option<&str>| {
        let e = table.iter().find(|e| e.pid == pid).expect("in the table");
        ProcEntry {
            start: start.map_or_else(|| e.start.clone(), str::to_string),
            ..e.clone()
        }
    };
    let dir = work.path().join("s");
    std::fs::create_dir_all(&dir).unwrap();
    write_kv(
        &dir.join("host.kv"),
        &[
            ("id", "s".into()),
            ("host_pid", dead.to_string()),
            ("child_pid", "0".into()),
            ("sock", dir.join("sock").display().to_string()),
            ("started_ms", "1".into()),
            ("heartbeat_ms", "100".into()),
        ],
    )
    .unwrap();
    // `keep`'s pid is recorded with another process's start time, as after a pid was reused.
    mason_step_host::registry::write_tree(
        &dir,
        &[
            entry(victim.id(), None),
            entry(keep.id(), Some("Mon Jan  1 00:00:00 2001")),
        ],
    );
    let n = reap_leftovers(&dir, Duration::from_millis(200));
    assert_eq!(n, 1, "only the process whose start time matches");
    victim.wait().unwrap();
    assert!(
        keep.try_wait().unwrap().is_none(),
        "the reused pid was left alone"
    );
    keep.kill().unwrap();
    keep.wait().unwrap();
}
