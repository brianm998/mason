// SPDX-License-Identifier: GPL-3.0-or-later
//! The step host through its transport: connect, reattach after the controller
//! is gone, and stop the child's tree.

use mason_step_host::client::{Event, HostClient};
use mason_step_host::launcher::{spawn_host, SpawnOptions};
use mason_step_host::protocol;
use mason_step_host::registry::{pid_alive, HostInfo};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const HOST: &str = env!("CARGO_BIN_EXE_step-host");

/// A command that prints `first` and then stays alive for a minute.
fn print_then_wait() -> Vec<String> {
    sh("echo first; sleep 60")
}

fn echo_and_exit() -> Vec<String> {
    sh("echo out")
}

/// `script` under the shell project commands run in: `sh`, or Git Bash on Windows (decision 0261).
fn sh(script: &str) -> Vec<String> {
    let shell = mason_platform::shell::shell_program().unwrap();
    vec![
        shell.to_string_lossy().into_owned(),
        "-c".into(),
        script.into(),
    ]
}

fn start(root: &Path, id: &str, cmd: &[String]) -> HostInfo {
    let cmd: Vec<&str> = cmd.iter().map(String::as_str).collect();
    let mut o = SpawnOptions::new(HOST, root, id, &cmd);
    o.heartbeat = Duration::from_millis(50);
    o.linger = Duration::from_secs(30);
    spawn_host(&o).unwrap()
}

fn root() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("h");
    (d, r)
}

fn connect(sock: &Path) -> HostClient {
    HostClient::connect(sock, protocol::PREVIOUS, protocol::CURRENT, "test").unwrap()
}

/// Hang guard for every read loop: never a speed check, only a stop for a lost exit or output.
const GUARD: Duration = Duration::from_secs(30);

/// The next event, or what went wrong, within the deadline.
fn next(c: &mut HostClient, end: Instant) -> Result<Event, String> {
    c.next_event_until(&|| Instant::now() >= end)
        .map_err(|e| format!("{e:?}"))
}

/// Read from `offset` until the bytes contain `needle`; `Err` says what was read instead.
fn read_until_within(
    c: &mut HostClient,
    offset: u64,
    needle: &str,
    limit: Duration,
) -> Result<String, String> {
    c.attach(offset).map_err(|e| format!("attach: {e:?}"))?;
    let end = Instant::now() + limit;
    let mut got = vec![];
    loop {
        match next(c, end) {
            Ok(Event::Data { bytes, .. }) => {
                got.extend(bytes);
                let text = String::from_utf8_lossy(&got).into_owned();
                if text.contains(needle) {
                    return Ok(text);
                }
            }
            Ok(_) => {}
            Err(e) => {
                return Err(format!(
                    "waiting for {needle:?}: {e}; read {} bytes so far: {:?}",
                    got.len(),
                    String::from_utf8_lossy(&got)
                ))
            }
        }
    }
}

fn read_until(c: &mut HostClient, offset: u64, needle: &str) -> String {
    read_until_within(c, offset, needle, GUARD).unwrap_or_else(|e| panic!("{e}"))
}

/// The host's directory listing, for failure messages (journal, record, socket).
fn journal_listing(root: &Path) -> String {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(root.join("a")) {
        for e in rd.flatten() {
            let len = e.metadata().map(|m| m.len()).unwrap_or(0);
            out.push(format!("{}={len}B", e.file_name().to_string_lossy()));
        }
    }
    out.sort();
    out.join(" ")
}

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_controller_connects_and_gets_output_and_the_exit() {
    let (_d, r) = root();
    let info = start(&r, "a", &echo_and_exit());
    let mut c = connect(&info.sock);
    c.attach(0).unwrap();
    let mut text = String::new();
    let end = Instant::now() + GUARD;
    let rec = loop {
        match next(&mut c, end) {
            Ok(Event::Data { bytes, .. }) => text.push_str(&String::from_utf8_lossy(&bytes)),
            Ok(Event::Heartbeat { .. }) => {}
            Ok(Event::Exit(rec)) => break rec,
            Err(e) => panic!(
                "no exit: {e}; output so far {text:?}; host dir: {}",
                journal_listing(&r)
            ),
        }
    };
    let text = text.trim();
    assert_eq!(text, "out");
    assert_eq!(rec.code, 0);
}

#[test]
fn a_new_controller_reattaches_by_the_endpoint_on_disk_after_the_first_is_gone() {
    let (_d, r) = root();
    let info = start(&r, "a", &print_then_wait());
    let seen = {
        let mut first = connect(&info.sock);
        read_until(&mut first, 0, "first")
        // the controller goes away here; the host and its child keep running
    };
    assert!(pid_alive(info.host_pid) && pid_alive(info.child_pid));

    // A new daemon finds the host from its record, not from anything in memory.
    let found = HostInfo::read(&r.join("a")).unwrap();
    assert_eq!(found.sock, info.sock);
    let mut second = connect(&found.sock);
    let again = read_until(&mut second, 0, "first");
    assert_eq!(again, seen, "the journal replays from the start");
    second.stop(100).unwrap();
    wait_until("the child to end", || !pid_alive(info.child_pid));
}

#[test]
fn stop_ends_the_child_and_the_exit_is_reported() {
    let (_d, r) = root();
    let info = start(&r, "a", &print_then_wait());
    let mut c = connect(&info.sock);
    read_until(&mut c, 0, "first");
    assert!(pid_alive(info.child_pid));
    c.stop(100).unwrap();
    let end = Instant::now() + GUARD;
    loop {
        match next(&mut c, end) {
            Ok(Event::Exit(rec)) => {
                assert_ne!(rec.code, 0, "it was stopped, not finished");
                break;
            }
            Ok(Event::Data { .. }) | Ok(Event::Heartbeat { .. }) => {}
            Err(e) => panic!("no exit after stop: {e}; host dir: {}", journal_listing(&r)),
        }
    }
    wait_until("the child to end", || !pid_alive(info.child_pid));
}

#[test]
fn read_until_reports_what_it_got_when_the_needle_never_comes() {
    let (_d, r) = root();
    let info = start(&r, "a", &print_then_wait());
    let mut c = connect(&info.sock);
    let err = read_until_within(&mut c, 0, "never-printed", Duration::from_millis(1500))
        .expect_err("the needle is never printed");
    assert!(err.contains("never-printed"), "{err}");
    assert!(
        err.contains("first"),
        "it names the bytes it did read: {err}"
    );
    c.stop(100).unwrap();
}
