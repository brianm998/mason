// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)] // Unix-only: signals, permission bits or unix sockets. Windows coverage comes with the later port tasks.

use mason_step_host::client::{collect_to_file, stop_or_reap, ClientError, Event, HostClient};
use mason_step_host::host::{
    check_sock_path, run_measuring, run_reading, sock_path, HostConfig, MAX_SOCK_PATH,
};
use mason_step_host::launcher::{
    exit_signal, launching, launching_under, spawn_host, spawn_host_within, SpawnOptions, HOST_ERR,
    START_LIMIT,
};
use mason_step_host::memory::{self, Reader, Stop};
use mason_step_host::protocol::{self, Frame};
use mason_step_host::registry::{
    lost_report, pid_alive, proc_pgid, proc_start, read_journal, read_kv, reap_dir, reap_verified,
    write_kv, ExitRecord, HostInfo, HostState, Registry,
};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const HOST: &str = env!("CARGO_BIN_EXE_step-host");
const CTL: &str = env!("CARGO_BIN_EXE_step-host-ctl");

fn opts(root: &Path, id: &str, script: &str) -> SpawnOptions {
    let mut o = SpawnOptions::new(HOST, root, id, &["sh", "-c", script]);
    o.heartbeat = Duration::from_millis(50);
    o.linger = Duration::from_secs(30);
    o
}

fn root() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("h");
    (d, r)
}

/// Read everything from `offset` to the exit, returning bytes, record and
/// the number of heartbeats seen.
fn drain(c: &mut HostClient, offset: u64) -> (Vec<u8>, ExitRecord, usize) {
    c.attach(offset).unwrap();
    let (mut bytes, mut beats) = (vec![], 0);
    loop {
        match c.next_event().unwrap() {
            Event::Data {
                offset: o,
                bytes: b,
            } => {
                assert_eq!(o, offset + bytes.len() as u64, "contiguous");
                bytes.extend(b);
            }
            Event::Heartbeat { .. } => beats += 1,
            Event::Exit(rec) => return (bytes, rec, beats),
        }
    }
}

fn connect(sock: &Path) -> HostClient {
    HostClient::connect(sock, protocol::PREVIOUS, protocol::CURRENT, "test").unwrap()
}

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn output_and_exit_status_come_back_with_stderr_merged() {
    let (_d, r) = root();
    let info = spawn_host(&opts(&r, "a", "echo out; echo err >&2; exit 3")).unwrap();
    let (bytes, rec, _) = drain(&mut connect(&info.sock), 0);
    assert_eq!(String::from_utf8(bytes).unwrap(), "out\nerr\n");
    assert_eq!((rec.code, rec.signal, rec.output_len), (3, 0, 8));
}

#[test]
fn output_after_the_recorded_exit_does_not_spoil_the_result() {
    let (d, r) = root();
    let go = d.path().join("go");
    // A grandchild keeps the output open and prints once told to.
    let script = format!(
        "echo first; (n=0; while [ ! -e '{}' ] && [ $n -lt 600 ]; do sleep 0.05; n=$((n+1)); \
         done; echo late) & exit 0",
        go.display()
    );
    spawn_host(&opts(&r, "a", &script)).unwrap();
    let dir = r.join("a");
    wait_until("the exit record", || ExitRecord::read(&dir).is_ok());
    assert_eq!(ExitRecord::read(&dir).unwrap().output_len, 6);
    std::fs::write(&go, "").unwrap();
    wait_until("the late line", || {
        read_journal(&dir, 0, 64).unwrap().len() > 6
    });
    let (received, exit) = (d.path().join("received"), d.path().join("exit"));
    let rec = collect_to_file(&dir, &received, &exit).unwrap();
    assert_eq!(rec.output_len, 6);
    assert_eq!(std::fs::read_to_string(received).unwrap(), "first\n");
}

#[test]
fn the_host_runs_in_its_own_session() {
    use nix::unistd::{getsid, Pid};
    let (_d, r) = root();
    let info = spawn_host(&opts(&r, "a", "sleep 5")).unwrap();
    let sid = getsid(Some(Pid::from_raw(info.host_pid as i32))).unwrap();
    assert_eq!(
        sid.as_raw() as u32,
        info.host_pid,
        "host is a session leader"
    );
    assert_ne!(sid, getsid(None).unwrap(), "not in our session");
    let child_sid = getsid(Some(Pid::from_raw(info.child_pid as i32))).unwrap();
    assert_eq!(child_sid, sid, "the child shares the host's session");
    let mut c = connect(&info.sock);
    c.stop(100).unwrap();
}

#[test]
fn a_new_controller_resumes_by_offset_without_loss_or_repeats() {
    let (_d, r) = root();
    let script = "i=1; while [ $i -le 60 ]; do echo line $i; i=$((i+1)); sleep 0.02; done";
    let info = spawn_host(&opts(&r, "a", script)).unwrap();
    let mut first = connect(&info.sock);
    first.attach(0).unwrap();
    let mut got = vec![];
    while got.len() < 100 {
        if let Event::Data { bytes, .. } = first.next_event().unwrap() {
            got.extend(bytes);
        }
    }
    drop(first); // the controller "dies"
    std::thread::sleep(Duration::from_millis(300)); // output continues unattended
    let (rest, rec, _) = drain(&mut connect(&info.sock), got.len() as u64);
    got.extend(rest);
    let want: String = (1..=60).map(|i| format!("line {i}\n")).collect();
    assert_eq!(String::from_utf8(got).unwrap(), want);
    assert_eq!(rec.code, 0);
}

#[test]
fn protocol_versions_current_and_previous_are_both_accepted() {
    let (_d, r) = root();
    let info = spawn_host(&opts(&r, "a", "sleep 0.6; echo done")).unwrap();

    let mut v1 = HostClient::connect(&info.sock, 1, 1, "old").unwrap();
    assert_eq!(v1.version, 1);
    let (_, _, beats) = drain(&mut v1, 0);
    assert_eq!(beats, 0, "version 1 has no heartbeats");

    let mut v2 = connect(&info.sock);
    assert_eq!(v2.version, 2);
    let (bytes, _, beats) = drain(&mut v2, 0);
    assert_eq!(bytes, b"done\n");
    let _ = beats; // child already finished: heartbeats are checked in the next test

    // A newer controller that also speaks ours negotiates down to current.
    assert_eq!(
        HostClient::connect(&info.sock, 1, 9, "future")
            .unwrap()
            .version,
        2
    );
    // One that speaks only versions we don't is refused with a reason.
    match HostClient::connect(&info.sock, 3, 4, "alien") {
        Err(ClientError::Rejected(why)) => {
            assert!(why.contains("no common protocol version"), "{why}")
        }
        other => panic!("expected rejection, got {:?}", other.map(|c| c.version)),
    }
}

#[test]
fn heartbeats_flow_to_v2_controllers_and_the_file_advances_unattended() {
    let (_d, r) = root();
    let info = spawn_host(&opts(&r, "a", "sleep 0.8")).unwrap();
    let (_, _, beats) = drain(&mut connect(&info.sock), 0);
    assert!(
        beats >= 3,
        "expected several heartbeats in 0.8s at 50ms, got {beats}"
    );

    let (_d2, r2) = root();
    let info = spawn_host(&opts(&r2, "b", "sleep 2")).unwrap();
    let reg = Registry::new(&r2);
    let a = reg.scan().unwrap()[0].last_heartbeat_ms.unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let b = reg.scan().unwrap()[0].last_heartbeat_ms.unwrap();
    assert!(
        b > a,
        "heartbeat file advances with no controller attached: {a} -> {b}"
    );
    connect(&info.sock).stop(100).unwrap();
}

#[test]
fn the_registry_tells_running_exited_and_lost_apart() {
    let (_d, r) = root();
    let reg = Registry::new(&r);
    let running = spawn_host(&opts(&r, "running", "sleep 30")).unwrap();
    let exited = spawn_host(&opts(&r, "exited", "echo bye; exit 4")).unwrap();
    let lost = spawn_host(&opts(&r, "lost", "echo partial; sleep 30")).unwrap();
    wait_until("exit record", || {
        matches!(state(&reg, "exited"), HostState::Exited(_))
    });
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(state(&reg, "running"), HostState::Running);
    match state(&reg, "exited") {
        HostState::Exited(rec) => assert_eq!((rec.code, rec.output_len), (4, 4)),
        s => panic!("{s:?}"),
    }

    // Kill the host itself: no exit record gets written.
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(lost.host_pid as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    wait_until("host death", || !pid_alive(lost.host_pid));
    assert_eq!(state(&reg, "lost"), HostState::Lost);
    let st = reg
        .scan()
        .unwrap()
        .into_iter()
        .find(|s| s.info.id == "lost")
        .unwrap();
    assert_eq!(
        st.journal_len, 8,
        "journal kept what was written before the death"
    );

    // The report says what is known: the host is gone, its child is not, the parent
    // saw signal 9, and the journal holds 8 bytes ending on a newline.
    let rep = lost_report(&reg.host_dir("lost")).unwrap();
    assert_eq!(
        (rep.host_pid, rep.child_pid),
        (lost.host_pid, lost.child_pid)
    );
    assert!(!rep.host_alive && rep.child_alive, "{rep:?}");
    assert_eq!(rep.signal, Some(9));
    assert_eq!((rep.journal_len, rep.ends_mid_line), (8, false));
    assert!(rep.last_heartbeat_ms.is_some() && rep.at_ms > 0);
    let text = rep.to_string();
    assert!(
        text.starts_with(&format!("host pid {} gone at ", lost.host_pid)),
        "{text}"
    );
    assert!(
        text.contains("killed by signal 9, no exit record"),
        "{text}"
    );

    // The controller can still salvage that output from disk.
    let dir = reg.host_dir("lost");
    match collect_to_file(&dir, &dir.join("rx"), &dir.join("ex")) {
        Err(ClientError::HostLost { collected }) => assert_eq!(collected, 8),
        other => panic!("{other:?}"),
    }
    assert_eq!(std::fs::read(dir.join("rx")).unwrap(), b"partial\n");

    // Cleanup of the child the killed host left behind (verified before it is killed).
    let r = reap_dir(&dir);
    assert!(r.child_group_killed && !r.host_killed, "{r:?}");
    connect(&running.sock).stop(100).unwrap();
    let _ = exited;
}

fn state(reg: &Registry, id: &str) -> HostState {
    reg.scan()
        .unwrap()
        .into_iter()
        .find(|s| s.info.id == id)
        .unwrap()
        .state
}

/// Start a controller whose standard error goes to `err`, so a failure can say why.
fn ctl(args: &[&str], err: &Path) -> Child {
    Command::new(CTL)
        .env("STEP_HOST_BIN", HOST)
        .args(args)
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(err).unwrap())
        .spawn()
        .unwrap_or_else(|e| panic!("cannot start {CTL}: {e}"))
}

/// Run a controller to its end. An error says how it ended and what it printed.
fn ctl_wait(args: &[&str], err: &Path) -> Result<(), String> {
    let mut c = ctl(args, err);
    let end = Instant::now() + Duration::from_secs(60);
    let ended = loop {
        if let Some(st) = c.try_wait().unwrap() {
            if st.success() {
                return Ok(());
            }
            break st.to_string();
        }
        if Instant::now() >= end {
            let _ = c.kill();
            let _ = c.wait();
            break "still running after 60s".to_string();
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let said = std::fs::read_to_string(err).unwrap_or_default();
    Err(format!("controller {args:?}: {ended}: {said}"))
}

/// Kill the controller `after_ms` into the run, then let a fresh one finish.
fn kill_then_resume(id: &str, script: &str, after_ms: u64) -> (String, String) {
    let (d, r) = root();
    let rs = r.to_str().unwrap();
    let first_err = d.path().join("run.err");
    let mut c = ctl(
        &["run", rs, id, "--hb-ms", "50", "--", "sh", "-c", script],
        &first_err,
    );
    // The daemon would have recorded its intent before launching; a host that
    // is not yet up has nothing to reattach to, so the kill points start once
    // it is. A busy machine can take far longer than `wait_until`'s 10 s to
    // start a new binary, so wait longer, and stop at once if the controller
    // gave up.
    let end = Instant::now() + Duration::from_secs(120);
    while !r.join(id).join("host.kv").exists() {
        let ended = c.try_wait().unwrap();
        // Looked at again: a quick controller may have written it and ended.
        if r.join(id).join("host.kv").exists() {
            break;
        }
        assert!(
            ended.is_none() && Instant::now() < end,
            "no host (killed at {after_ms}ms; first controller: {ended:?}): {}",
            std::fs::read_to_string(&first_err).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(after_ms));
    let _ = c.kill();
    let _ = c.wait();
    let dir = r.join(id);
    if let Err(e) = ctl_wait(&["attach", rs, id], &d.path().join("attach.err")) {
        let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
        panic!(
            "the replacement controller did not finish (killed at {after_ms}ms): {e}\n\
             first controller: {}\nhost: {}\nexit.kv: {}",
            read(&first_err),
            read(&dir.join(HOST_ERR)),
            read(&dir.join("exit.kv")),
        );
    }
    let out = std::fs::read_to_string(dir.join("received")).unwrap();
    let exit = std::fs::read_to_string(dir.join("exit_status")).unwrap();
    drop(d);
    (out, exit)
}

#[test]
fn killing_the_controller_during_output_loses_nothing() {
    let script = "i=1; while [ $i -le 150 ]; do echo line $i; i=$((i+1)); sleep 0.01; done; exit 7";
    let want: String = (1..=150).map(|i| format!("line {i}\n")).collect();
    for after in [30, 120, 400, 900] {
        let (out, exit) = kill_then_resume("o", script, after);
        assert_eq!(out, want, "killed at {after} ms");
        assert!(exit.contains("code=7"), "{exit}");
    }
}

#[test]
fn killing_the_controller_around_child_exit_loses_nothing() {
    for after in [250, 300, 350, 400, 450, 600] {
        let (out, exit) = kill_then_resume("e", "sleep 0.35; echo end; exit 5", after);
        assert_eq!(out, "end\n", "killed at {after} ms");
        assert!(exit.contains("code=5"), "killed at {after} ms: {exit}");
    }
}

#[test]
fn a_controller_dying_mid_socket_write_does_not_hurt_the_host() {
    let (_d, r) = root();
    let info = spawn_host(&opts(&r, "a", "echo alive; sleep 0.5; echo still")).unwrap();
    let dial = || UnixStream::connect(&info.sock).unwrap();

    // Half a length prefix, then gone.
    dial().write_all(&[0, 0]).unwrap();
    // A length that promises more than ever arrives.
    dial().write_all(&[0, 0, 0, 50, 1, 0]).unwrap();
    // An absurd length.
    dial().write_all(&[0xff, 0xff, 0xff, 0xff]).unwrap();
    // An unknown frame type.
    dial()
        .write_all(&protocol::encode(&Frame::Release)[..4])
        .unwrap();
    let mut s = dial();
    s.write_all(&[0, 0, 0, 1, 99]).unwrap();
    // A good Hello followed by half an Attach.
    let mut s = dial();
    protocol::write_frame(
        &mut s,
        &Frame::Hello {
            min: 1,
            max: 2,
            name: "x".into(),
        },
    )
    .unwrap();
    let attach = protocol::encode(&Frame::Attach { offset: 0 });
    s.write_all(&attach[..6]).unwrap();
    drop(s);
    // Garbage where Hello should be.
    let mut s = dial();
    protocol::write_frame(&mut s, &Frame::Release).unwrap();
    drop(s);

    let (bytes, rec, _) = drain(&mut connect(&info.sock), 0);
    assert_eq!(bytes, b"alive\nstill\n");
    assert_eq!(rec.code, 0);
}

#[test]
fn attaching_beyond_the_journal_is_refused() {
    let (_d, r) = root();
    let info = spawn_host(&opts(&r, "a", "echo x; sleep 1")).unwrap();
    let mut c = connect(&info.sock);
    c.attach(9999).unwrap();
    assert!(matches!(c.next_event(), Err(ClientError::Rejected(_))));
    connect(&info.sock).stop(100).unwrap();
}

#[test]
fn stop_terminates_the_whole_process_group() {
    let (_d, r) = root();
    let info = spawn_host(&opts(&r, "a", "sleep 60 & echo $!; wait")).unwrap();
    let mut c = connect(&info.sock);
    c.attach(0).unwrap();
    let mut out = vec![];
    while !out.contains(&b'\n') {
        if let Event::Data { bytes, .. } = c.next_event().unwrap() {
            out.extend(bytes);
        }
    }
    let grandchild: u32 = String::from_utf8(out).unwrap().trim().parse().unwrap();
    assert!(pid_alive(grandchild));
    c.stop(2000).unwrap();
    loop {
        if let Event::Exit(rec) = c.next_event().unwrap() {
            assert_eq!((rec.code, rec.signal), (-1, 15), "SIGTERM'd");
            break;
        }
    }
    wait_until("grandchild gone", || !pid_alive(grandchild));
}

/// Start a step whose child leaves a perl process in a process group of its own
/// (as test runners do), stop it with `grace_ms`, and wait for that process to
/// go. `perl` is extra code run before it sleeps.
fn stop_with_escaped_descendant(perl: &str, grace_ms: u32) {
    let (_d, r) = root();
    let script = format!("perl -e '$|=1; setpgrp(0,0); {perl} print qq($$\\n); sleep 600' & wait");
    let info = spawn_host(&opts(&r, "a", &script)).unwrap();
    let mut c = connect(&info.sock);
    c.attach(0).unwrap();
    let mut out = vec![];
    while !out.contains(&b'\n') {
        if let Event::Data { bytes, .. } = c.next_event().unwrap() {
            out.extend(bytes);
        }
    }
    let escaped: u32 = String::from_utf8(out).unwrap().trim().parse().unwrap();
    assert!(pid_alive(escaped));
    assert_ne!(
        proc_pgid(escaped),
        Some(info.child_pid),
        "it left the command's group"
    );
    c.stop(grace_ms).unwrap();
    loop {
        if let Event::Exit(_) = c.next_event().unwrap() {
            break;
        }
    }
    // Bounded by attempts, not by elapsed time.
    let mut gone = false;
    for _ in 0..2000 {
        if !pid_alive(escaped) {
            gone = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if !gone {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(escaped as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    assert!(gone, "the descendant in its own process group is gone");
}

#[test]
fn stop_terminates_a_descendant_that_moved_to_its_own_process_group() {
    stop_with_escaped_descendant("", 2000);
}

#[test]
fn a_descendant_in_its_own_group_that_ignores_terminate_is_killed_too() {
    stop_with_escaped_descendant("$SIG{TERM}='IGNORE';", 300);
}

#[test]
fn a_child_that_ignores_terminate_is_killed_after_the_grace_period() {
    let (_d, r) = root();
    let info = spawn_host(&opts(
        &r,
        "a",
        "trap '' TERM; echo ready; while true; do sleep 0.05; done",
    ))
    .unwrap();
    let mut c = connect(&info.sock);
    c.attach(0).unwrap();
    while !matches!(c.next_event().unwrap(), Event::Data { .. }) {}
    let t = Instant::now();
    c.stop(300).unwrap();
    loop {
        if let Event::Exit(rec) = c.next_event().unwrap() {
            assert_eq!(rec.signal, 9);
            break;
        }
    }
    assert!(
        t.elapsed() >= Duration::from_millis(250),
        "waited out the grace period"
    );
}

#[test]
fn release_ends_the_host_but_the_files_stay_readable() {
    let (_d, r) = root();
    let info = spawn_host(&opts(&r, "a", "echo kept; exit 2")).unwrap();
    let dir = r.join("a");
    let rec = collect_to_file(&dir, &dir.join("rx"), &dir.join("ex")).unwrap();
    assert_eq!((rec.code, rec.output_len), (2, 5));
    wait_until("host to leave", || !pid_alive(info.host_pid));
    assert!(!info.sock.exists(), "socket removed");
    // With the host gone, a second collection works from the files alone.
    let again = collect_to_file(&dir, &dir.join("rx2"), &dir.join("ex2")).unwrap();
    assert_eq!((again.code, again.output_len), (2, 5));
    assert_eq!(std::fs::read(dir.join("rx2")).unwrap(), b"kept\n");
}

/// A new host's collection into the log and exit status an earlier run left under its name.
fn collect_over(script: &str, old: &str, finished_first: bool) {
    let (_d, r) = root();
    let dir = r.join("a");
    let (rx, ex) = (r.join("a.log"), r.join("a.exit"));
    std::fs::create_dir_all(&r).unwrap();
    std::fs::write(&rx, old).unwrap();
    std::fs::write(&ex, "code=1\nsignal=0\n").unwrap();
    spawn_host(&opts(&r, "a", script)).unwrap();
    if finished_first {
        wait_until("the exit record", || dir.join("exit.kv").exists());
    }
    let mut seen = vec![];
    let rec = mason_step_host::client::collect_to_file_observed(&dir, &rx, &ex, &mut |off, b| {
        assert_eq!(off, seen.len() as u64, "from the start, contiguous");
        seen.extend_from_slice(b);
    })
    .unwrap_or_else(|e| panic!("cannot collect the command's result: {e}"));
    assert_eq!(rec.code, 0);
    assert_eq!(std::fs::read_to_string(&rx).unwrap(), "the new run\n");
    assert_eq!(seen, b"the new run\n");
    assert_eq!(read_kv(&ex).unwrap()["code"], "0");
}

#[test]
fn a_new_host_is_not_refused_over_a_longer_log_of_an_earlier_run() {
    collect_over("echo the new run", &"an earlier run\n".repeat(100), false);
}

#[test]
fn a_new_host_past_the_length_of_an_earlier_log_is_not_joined_to_it() {
    collect_over("echo the new run", "old\n", true);
}

#[test]
fn a_detached_collection_goes_on_where_it_was() {
    let (d, r) = root();
    let go = d.path().join("go");
    let script = format!(
        "echo one; while [ ! -e '{}' ]; do sleep 0.02; done; echo two",
        go.display()
    );
    spawn_host(&opts(&r, "a", &script)).unwrap();
    let dir = r.join("a");
    let (rx, ex) = (r.join("a.log"), r.join("a.exit"));
    let got = std::cell::Cell::new(0);
    let first = mason_step_host::client::collect_to_file_until(
        &dir,
        &rx,
        &ex,
        &mut |_, b| got.set(got.get() + b.len()),
        Some(&|| got.get() >= 4),
    );
    assert!(matches!(first, Err(ClientError::Detached)), "{first:?}");
    std::fs::write(&go, "").unwrap();
    let mut rest = vec![];
    mason_step_host::client::collect_to_file_observed(&dir, &rx, &ex, &mut |off, b| {
        assert_eq!(off, 4 + rest.len() as u64, "nothing is read again");
        rest.extend_from_slice(b);
    })
    .unwrap();
    assert_eq!(rest, b"two\n");
    assert_eq!(std::fs::read(&rx).unwrap(), b"one\ntwo\n");
}

#[test]
fn an_uncollected_result_lingers_then_the_host_leaves() {
    let (_d, r) = root();
    let mut o = opts(&r, "a", "echo x");
    o.linger = Duration::from_millis(300);
    let info = spawn_host(&o).unwrap();
    wait_until("host to leave after linger", || !pid_alive(info.host_pid));
    let dir = r.join("a");
    let rec = collect_to_file(&dir, &dir.join("rx"), &dir.join("ex")).unwrap();
    assert_eq!(rec.output_len, 2);
}

#[test]
fn no_process_table_read_happens_after_the_command_has_exited() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    static READS: AtomicUsize = AtomicUsize::new(0);
    static AFTER_EXIT: AtomicUsize = AtomicUsize::new(0);
    fn table() -> Vec<mason_platform::process::ProcEntry> {
        if DIR.get().unwrap().join("exit.kv").exists() {
            AFTER_EXIT.fetch_add(1, SeqCst);
        }
        READS.fetch_add(1, SeqCst);
        mason_platform::process::read_table()
    }
    let (d, r) = root();
    let dir = r.join("a");
    DIR.set(dir.clone()).unwrap();
    let go = d.path().join("go");
    let cfg = HostConfig {
        dir: dir.clone(),
        id: "a".into(),
        cmd: vec![
            "sh".into(),
            "-c".into(),
            format!("while [ ! -e '{}' ]; do sleep 0.05; done", go.display()),
        ],
        cwd: None,
        env: vec![],
        clear_env: false,
        stdin: None,
        // Several looks' worth: the host stays while its result is uncollected.
        linger: Duration::from_secs(7),
        heartbeat: Duration::from_millis(50),
        memory_limit_mb: 0,
        agent: false,
    };
    let host = std::thread::spawn(move || run_reading(cfg, table, || {}));
    wait_until("the first look", || READS.load(SeqCst) > 0);
    std::fs::write(&go, "").unwrap();
    host.join().unwrap().unwrap();
    assert!(dir.join("exit.kv").exists());
    assert_eq!(AFTER_EXIT.load(SeqCst), 1, "the last look and no other");
}

/// A config for a host run on a thread of this process, so its `accept` returns can be counted.
fn in_process(dir: &Path, linger: Duration) -> HostConfig {
    HostConfig {
        dir: dir.to_path_buf(),
        id: "a".into(),
        cmd: vec!["sh".into(), "-c".into(), "echo late".into()],
        cwd: None,
        env: vec![],
        clear_env: false,
        stdin: None,
        linger,
        heartbeat: Duration::from_millis(50),
        memory_limit_mb: 0,
        agent: false,
    }
}

#[test]
fn a_host_stops_heartbeating_once_the_exit_is_on_disk() {
    let (_d, r) = root();
    let mut o = opts(&r, "a", "echo x");
    o.heartbeat = Duration::from_millis(20);
    let info = spawn_host(&o).unwrap();
    let dir = r.join("a");
    wait_until("the exit record", || dir.join("exit.kv").exists());
    // A host that still beats puts the file back within 20 ms of each removal, so only one
    // that has stopped leaves it gone for a second.
    wait_until("the heartbeat to stop", || {
        let _ = std::fs::remove_file(dir.join("hb"));
        std::thread::sleep(Duration::from_secs(1));
        !dir.join("hb").exists()
    });
    assert!(pid_alive(info.host_pid), "the host waits to be collected");
    let rec = collect_to_file(&dir, &dir.join("rx"), &dir.join("ex")).unwrap();
    assert_eq!(rec.output_len, 2);
}

#[test]
fn a_finished_host_whose_directory_is_removed_leaves_at_once() {
    let (_d, r) = root();
    let mut o = opts(&r, "a", "echo x");
    // Far longer than the test may take: only the missing directory can end this host.
    o.linger = Duration::from_secs(3600);
    let info = spawn_host(&o).unwrap();
    let dir = r.join("a");
    wait_until("the exit record", || dir.join("exit.kv").exists());
    // A beat in flight can put a file back while the directory is being removed.
    wait_until("the directory to go", || {
        std::fs::remove_dir_all(&dir).is_ok()
    });
    wait_until("the host to leave", || !pid_alive(info.host_pid));
}

#[test]
fn a_client_after_the_exit_is_served_and_its_release_ends_the_host() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    static ACCEPTS: AtomicUsize = AtomicUsize::new(0);
    let (_d, r) = root();
    let dir = r.join("a");
    // Far longer than the test may take: only the release can end this host.
    let cfg = in_process(&dir, Duration::from_secs(3600));
    let host = std::thread::spawn(move || {
        run_reading(cfg, mason_platform::process::read_table, || {
            ACCEPTS.fetch_add(1, SeqCst);
        })
    });
    wait_until("the exit record", || dir.join("exit.kv").exists());
    let mut c = connect(&dir.join("sock"));
    let (bytes, rec, _) = drain(&mut c, 0);
    assert_eq!((bytes.as_slice(), rec.code), (&b"late\n"[..], 0));
    c.release().unwrap();
    wait_until("the released host to end", || host.is_finished());
    host.join().unwrap().unwrap();
    assert!(!dir.join("sock").exists(), "socket removed");
    assert_eq!(
        ACCEPTS.load(SeqCst),
        2,
        "the client and the host's own wake: no polling"
    );
}

#[test]
fn a_host_no_client_reaches_lingers_out_without_polling() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    static ACCEPTS: AtomicUsize = AtomicUsize::new(0);
    let (_d, r) = root();
    let dir = r.join("a");
    let cfg = in_process(&dir, Duration::from_millis(500));
    let host = std::thread::spawn(move || {
        run_reading(cfg, mason_platform::process::read_table, || {
            ACCEPTS.fetch_add(1, SeqCst);
        })
    });
    wait_until("the host to linger out", || host.is_finished());
    host.join().unwrap().unwrap();
    assert!(dir.join("exit.kv").exists() && !dir.join("sock").exists());
    assert_eq!(ACCEPTS.load(SeqCst), 1, "only the host's own wake");
}

#[test]
fn a_descendant_left_by_an_exited_command_is_still_recorded() {
    let (_d, r) = root();
    // Started after the host's first look and left before its second.
    let script = "sleep 0.5; sleep 60 >/dev/null 2>&1 & echo $!";
    let info = spawn_host(&opts(&r, "a", script)).unwrap();
    let mut c = connect(&info.sock);
    let (out, rec, _) = drain(&mut c, 0);
    assert_eq!(rec.code, 0);
    let left: u32 = String::from_utf8(out).unwrap().trim().parse().unwrap();
    c.release().unwrap();
    wait_until("the host to leave", || !pid_alive(info.host_pid));
    let recorded = mason_step_host::registry::read_tree(&r.join("a"));
    let _ = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(left as i32),
        nix::sys::signal::Signal::SIGKILL,
    );
    assert!(recorded.iter().any(|e| e.pid == left), "{recorded:?}");
}

#[test]
fn a_command_that_cannot_start_is_a_result_not_a_crash() {
    let (_d, r) = root();
    let o = SpawnOptions::new(HOST, &r, "a", &["/no/such/binary"]);
    let info = spawn_host(&o).unwrap();
    let (bytes, rec, _) = drain(&mut connect(&info.sock), 0);
    assert_eq!(rec.code, 127);
    assert!(String::from_utf8(bytes)
        .unwrap()
        .contains("failed to start"));
}

#[test]
fn cwd_and_environment_reach_the_child() {
    let (_d, r) = root();
    let work = tempfile::tempdir().unwrap();
    let mut o = opts(&r, "a", "echo $MASON_TEST_VAR; pwd -P");
    o.cwd = Some(work.path().to_path_buf());
    o.env = vec![("MASON_TEST_VAR".into(), "hello world".into())];
    let info = spawn_host(&o).unwrap();
    let (bytes, _, _) = drain(&mut connect(&info.sock), 0);
    let text = String::from_utf8(bytes).unwrap();
    let want = std::fs::canonicalize(work.path()).unwrap();
    assert_eq!(text, format!("hello world\n{}\n", want.display()));
}

#[test]
fn pinned_gate_variables_are_removed_unless_the_daemon_sets_them() {
    // One test for every variable: the process environment is shared, so they run in turn.
    for k in mason_step_host::host::PINNED_ENV {
        std::env::set_var(k, "from-outside");
        let (_d, r) = root();
        let script = format!("echo \"[${{{k}-unset}}]\"");
        let info = spawn_host(&opts(&r, "a", &script)).unwrap();
        let (bytes, _, _) = drain(&mut connect(&info.sock), 0);
        assert_eq!(String::from_utf8(bytes).unwrap(), "[unset]\n", "{k} leaked");
        // The daemon's own value for the child still arrives.
        let (_d, r) = root();
        let mut o = opts(&r, "b", &script);
        o.env = vec![(k.to_string(), "from-daemon".into())];
        let info = spawn_host(&o).unwrap();
        let (bytes, _, _) = drain(&mut connect(&info.sock), 0);
        assert_eq!(String::from_utf8(bytes).unwrap(), "[from-daemon]\n", "{k}");
        std::env::remove_var(k);
    }
}

#[test]
fn large_output_streams_in_order() {
    let (_d, r) = root();
    let info = spawn_host(&opts(&r, "a", "head -c 3000000 /dev/zero | tr '\\0' 'x'")).unwrap();
    let (bytes, rec, _) = drain(&mut connect(&info.sock), 0);
    assert_eq!(bytes.len(), 3_000_000);
    assert!(bytes.iter().all(|b| *b == b'x'));
    assert_eq!(rec.output_len, 3_000_000);
}

#[test]
fn stdin_comes_from_a_file_and_clear_env_hides_ours() {
    let (d, r) = root();
    let input = d.path().join("in.txt");
    std::fs::write(&input, "from a file\n").unwrap();
    // A variable in *our* environment, inherited by the host, must not reach a cleared child.
    std::env::set_var("MASON_LEAK_CHECK", "leaked");
    let mut o = SpawnOptions::new(
        HOST,
        &r,
        "a",
        &[
            "sh",
            "-c",
            "cat; echo leak=[$MASON_LEAK_CHECK] kept=[$KEEP]",
        ],
    );
    o.stdin = Some(input);
    o.clear_env = true;
    o.env = vec![
        ("PATH".into(), std::env::var("PATH").unwrap()),
        ("KEEP".into(), "yes".into()),
    ];
    let info = spawn_host(&o).unwrap();
    let (bytes, rec, _) = drain(&mut connect(&info.sock), 0);
    assert_eq!(
        String::from_utf8(bytes).unwrap(),
        "from a file\nleak=[] kept=[yes]\n"
    );
    assert_eq!(rec.code, 0);
}

fn set_kv(dir: &Path, f: impl FnOnce(&mut std::collections::HashMap<String, String>)) {
    let mut kv = read_kv(&dir.join("host.kv")).unwrap();
    f(&mut kv);
    let pairs: Vec<(&str, String)> = kv.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    write_kv(&dir.join("host.kv"), &pairs).unwrap();
}

#[test]
fn a_lost_report_notices_a_journal_cut_off_mid_line() {
    let (_d, r) = root();
    let h = spawn_host(&opts(&r, "cut", "printf abc; sleep 30")).unwrap();
    wait_until("output", || {
        std::fs::metadata(r.join("cut/journal")).is_ok_and(|m| m.len() == 3)
    });
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(h.host_pid as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    wait_until("host death", || !pid_alive(h.host_pid));
    let rep = lost_report(&r.join("cut")).unwrap();
    assert!(rep.ends_mid_line && rep.journal_len == 3, "{rep:?}");
    assert!(rep.to_string().contains("cut off mid-line"));
    reap_dir(&r.join("cut"));
}

#[test]
fn reap_leaves_a_recycled_pid_alone() {
    let (_d, r) = root();
    let h = spawn_host(&opts(&r, "live", "sleep 30")).unwrap();
    let dir = r.join("live");
    let orig = read_kv(&dir.join("host.kv")).unwrap();
    assert!(!orig["host_start"].is_empty() && !orig["child_start"].is_empty());
    // The pids are alive, and the host's command line names step-host and the directory,
    // but the start strings say these are not the processes that were recorded.
    set_kv(&dir, |kv| {
        kv.insert("host_start".into(), "Thu Jan  1 00:00:00 1970".into());
        kv.insert("child_start".into(), "Thu Jan  1 00:00:00 1970".into());
    });
    let out = reap_dir(&dir);
    assert!(!out.host_killed && !out.child_group_killed, "{out:?}");
    assert!(pid_alive(h.host_pid) && pid_alive(h.child_pid));
    // Entries from an older host carry no start strings at all.
    set_kv(&dir, |kv| {
        kv.remove("host_start");
        kv.remove("child_start");
    });
    let out = reap_dir(&dir);
    assert!(!out.host_killed && !out.child_group_killed, "{out:?}");
    assert!(pid_alive(h.host_pid) && pid_alive(h.child_pid));
    // The true entry is killed.
    set_kv(&dir, |kv| {
        kv.extend(orig);
    });
    let out = reap_dir(&dir);
    assert!(out.host_killed && out.child_group_killed, "{out:?}");
}

#[test]
fn reap_leaves_another_process_and_protected_pids_alone() {
    let (_d, r) = root();
    let h = spawn_host(&opts(&r, "base", "sleep 30")).unwrap();
    let dir = r.join("base");
    // Another process with correct start strings: not a step host, not a group leader.
    let mut other = Command::new("sleep").arg("30").spawn().unwrap();
    let pid = other.id();
    let start = proc_start(pid).unwrap();
    set_kv(&dir, |kv| {
        kv.insert("host_pid".into(), pid.to_string());
        kv.insert("child_pid".into(), pid.to_string());
        kv.insert("host_start".into(), start.clone());
        kv.insert("child_start".into(), start.clone());
    });
    let out = reap_dir(&dir);
    assert!(!out.host_killed && !out.child_group_killed, "{out:?}");
    assert!(pid_alive(pid));
    // Pids 0 and 1, and our own pid and group, are never signalled (we would not be here).
    let own = std::process::id();
    let own_start = proc_start(own).unwrap();
    let own_pg = nix::unistd::getpgrp().as_raw() as u32;
    for (host, child) in [(0, 0), (1, 1), (own, own), (own_pg, own_pg)] {
        set_kv(&dir, |kv| {
            kv.insert("host_pid".into(), host.to_string());
            kv.insert("child_pid".into(), child.to_string());
            kv.insert("host_start".into(), own_start.clone());
            kv.insert("child_start".into(), own_start.clone());
        });
        let out = reap_dir(&dir);
        assert!(
            !out.host_killed && !out.child_group_killed,
            "{host}: {out:?}"
        );
    }
    let _ = other.kill();
    let _ = other.wait();
    // Put the real pids back and finish the host properly.
    set_kv(&dir, |kv| {
        kv.insert("host_pid".into(), h.host_pid.to_string());
        kv.insert("child_pid".into(), h.child_pid.to_string());
    });
    connect(&h.sock).stop(100).unwrap();
    let _ = reap_verified(&r);
}

/// A stand-in for the host binary whose launch freezes for `secs` before the real
/// host starts, and leaves `marker` behind if it gets that far.
fn freezing_host(dir: &Path, secs: u32, marker: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let stub = dir.join("frozen-host");
    let body = format!(
        "#!/bin/sh\nsleep {secs}\ntouch '{}'\nexec '{HOST}' \"$@\"\n",
        marker.display()
    );
    std::fs::write(&stub, body).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    stub
}

/// `spawn_host_within`, retrying while another test's fork still holds the stub
/// open for writing (ETXTBSY).
fn launch(o: &SpawnOptions, limit: Duration) -> std::io::Result<HostInfo> {
    loop {
        match spawn_host_within(o, limit) {
            Err(e) if e.raw_os_error() == Some(26) => std::thread::sleep(Duration::from_millis(20)),
            other => return other,
        }
    }
}

#[test]
fn the_start_limit_outlasts_the_longest_launch_freeze_seen() {
    assert!(START_LIMIT > Duration::from_secs(22 * 60));
}

#[test]
fn a_launch_that_freezes_is_waited_for() {
    let (d, r) = root();
    let mut o = opts(&r, "a", "echo up");
    o.host_bin = freezing_host(d.path(), 1, &d.path().join("reached"));
    let info = launch(&o, Duration::from_secs(60)).unwrap();
    let (bytes, rec, _) = drain(&mut connect(&info.sock), 0);
    assert_eq!(bytes, b"up\n");
    assert_eq!(rec.code, 0);
    connect(&info.sock).stop(100).unwrap();
}

#[test]
fn a_launch_given_up_on_cannot_come_up_later() {
    let (d, r) = root();
    let marker = d.path().join("reached");
    let mut o = opts(&r, "a", "echo ran");
    o.host_bin = freezing_host(d.path(), 2, &marker);
    let e = launch(&o, Duration::from_millis(200)).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::TimedOut, "{e}");
    assert!(e.to_string().contains("did not start"), "{e}");

    // Past the moment the frozen launch would have gone on by itself.
    std::thread::sleep(Duration::from_secs(3));
    let dir = r.join("a");
    assert!(!marker.exists(), "the launch went on after it was given up");
    assert!(!dir.exists(), "a host came up after it was given up");
    let (signal, _) = exit_signal(&dir).expect("the killed launch was reaped");
    assert_eq!(signal, Some(9));
}

/// A `--host-bin` that sleeps before it becomes the real host.
fn slow_host(dir: &Path, secs: u32) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join("slow-host");
    std::fs::write(
        &p,
        format!("#!/bin/sh\nsleep {secs}\nexec \"{HOST}\" \"$@\"\n"),
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

type Launch = std::thread::JoinHandle<std::io::Result<()>>;

/// [`launch`] on its own thread.
fn launch_on_a_thread(o: SpawnOptions, limit: Duration) -> Launch {
    std::thread::spawn(move || launch(&o, limit).map(|_| ()))
}

/// Wait until `listed` is true or the launch `h` has ended. A launch that ended without
/// being seen listed never will be, so say how it ended instead of waiting out the time.
fn wait_listed(what: &str, h: Launch, mut listed: impl FnMut() -> bool) -> Result<Launch, String> {
    let mut seen = false;
    wait_until(what, || {
        // Read before looking at the list, so a launch cannot end between the two unseen.
        let ended = h.is_finished();
        seen = listed();
        seen || ended
    });
    if seen {
        return Ok(h);
    }
    Err(match h.join().unwrap() {
        Err(e) => format!("the launch failed while waiting for {what}: {e}"),
        Ok(()) => format!("the launch succeeded while waiting for {what}, never seen listed"),
    })
}

#[test]
fn a_launch_is_listed_while_it_waits_and_gone_after_success() {
    let (d, r) = root();
    let mut o = opts(&r, "t7r1-listed", "sleep 5");
    o.host_bin = slow_host(d.path(), 1);
    let h = launch_on_a_thread(o, START_LIMIT);
    let h = wait_listed("the launch is listed", h, || {
        launching().iter().any(|l| l.id == "t7r1-listed")
    })
    .unwrap();
    h.join().unwrap().unwrap();
    assert!(launching().iter().all(|l| l.id != "t7r1-listed"));
}

#[test]
fn a_launch_is_gone_after_a_timeout() {
    let (d, r) = root();
    let mut o = opts(&r, "t7r1-timeout", "sleep 5");
    o.host_bin = slow_host(d.path(), 30);
    let h = launch_on_a_thread(o, Duration::from_millis(600));
    let h = wait_listed("the launch is listed", h, || {
        launching().iter().any(|l| l.id == "t7r1-timeout")
    })
    .unwrap();
    let e = h.join().unwrap().unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::TimedOut, "{e}");
    assert!(launching().iter().all(|l| l.id != "t7r1-timeout"));
}

#[test]
fn a_reap_writes_the_kills_ledger_and_an_unmatched_one_writes_nothing() {
    let r = std::env::temp_dir().join(format!("kills-ledger-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&r);
    let dir = r.join("h1");
    std::fs::create_dir_all(&dir).unwrap();
    // A host whose recorded start strings match nothing: nothing is signalled or written.
    write_kv(
        &dir.join("host.kv"),
        &[
            ("host_start", "no such start".into()),
            ("child_start", "no such start".into()),
        ],
    )
    .unwrap();
    mason_step_host::registry::reap_dir_by(&dir, "test sender");
    assert!(!dir.join("kills").exists());
    mason_step_host::registry::note_kill(&dir, "test sender", 9);
    let text = std::fs::read_to_string(dir.join("kills")).unwrap();
    assert!(
        text.contains("test_sender") && text.contains("signal=9"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn a_launch_is_listed_only_under_the_root_it_started_in() {
    let (d, r) = root();
    let (_d2, r2) = root();
    let mut o = opts(&r, "t578-scoped", "sleep 5");
    o.host_bin = slow_host(d.path(), 1);
    let h = launch_on_a_thread(o, START_LIMIT);
    let h = wait_listed("the launch is listed under its root", h, || {
        launching_under(&r).iter().any(|l| l.id == "t578-scoped")
    })
    .unwrap();
    assert!(launching_under(&r2).iter().all(|l| l.id != "t578-scoped"));
    h.join().unwrap().unwrap();
    assert!(launching_under(&r).is_empty());
}

#[test]
fn a_host_that_exits_before_it_is_up_says_why() {
    let (d, r) = root();
    let mut o = opts(&r, "a", "echo never");
    // The host opens its command's standard input before it is up, and cannot.
    o.stdin = Some(d.path().join("no-such-input"));
    let e = spawn_host(&o).unwrap_err().to_string();
    assert!(e.contains("exited before it was up"), "{e}");
    assert!(e.contains("cannot open stdin"), "{e}");
    assert!(e.contains("no-such-input"), "{e}");
    assert!(e.contains("exit status: 1"), "{e}");
    let kept = std::fs::read_to_string(r.join("a").join(HOST_ERR)).unwrap();
    assert!(kept.contains("step-host: cannot open stdin"), "{kept}");
}

/// A hosts root under `d` that puts the socket of host `a` one byte over the limit.
fn root_over_the_limit(d: &Path) -> PathBuf {
    // `<root>/a/sock` is the root and 7 more characters.
    let used = d.as_os_str().len() + 1;
    d.join("r".repeat(MAX_SOCK_PATH + 1 - 7 - used))
}

#[test]
fn a_launch_refused_before_it_is_listed_reports_why() {
    let (d, _) = root();
    let o = opts(&root_over_the_limit(d.path()), "a", "echo never");
    let h = launch_on_a_thread(o, START_LIMIT);
    // A timeout would panic inside; the refusal comes back as the launch's own error.
    let why = wait_listed("the launch is listed", h, || false).unwrap_err();
    assert!(why.contains("the launch failed"), "{why}");
    assert!(why.contains("101 characters"), "{why}");
}

#[test]
fn a_socket_path_over_the_limit_is_refused_before_a_host_is_started() {
    let (d, _) = root();
    let r = root_over_the_limit(d.path());
    let sock = r.join("a").join("sock");
    assert_eq!(sock.as_os_str().len(), MAX_SOCK_PATH + 1);
    let marker = d.path().join("reached");
    let mut o = opts(&r, "a", "echo never");
    o.host_bin = freezing_host(d.path(), 0, &marker);
    let e = spawn_host(&o).unwrap_err().to_string();
    assert!(e.contains("101 characters"), "{e}");
    assert!(e.contains(&sock.display().to_string()), "{e}");
    assert!(!marker.exists() && !r.exists(), "nothing was started");
}

/// The id shapes that did not fit under a data directory of 46 characters.
const LONG_IDS: [&str; 4] = [
    "redbase-lift-u1798263736554-exit-scripts-landing",
    "outside-69d62b6e21-rerun-u-exit-scripts-landing",
    "confirm-8688bc291e93-1798232265473-u-exit-scripts~confirm",
    "b2281-post-bisect0-u1798215867983-swift-clients",
];

#[test]
fn a_long_id_has_a_socket_that_fits_and_a_short_one_keeps_its_own() {
    let hosts = PathBuf::from("/Users/abcde/Library/Application Support/mason/h");
    assert_eq!(hosts.parent().unwrap().as_os_str().len(), 46);
    let mut seen = std::collections::HashSet::new();
    for id in LONG_IDS {
        let dir = hosts.join(id);
        assert!(check_sock_path(&dir.join("sock")).is_err(), "{id} fits");
        let sock = sock_path(&dir);
        check_sock_path(&sock).unwrap();
        assert_eq!(sock.parent(), Some(hosts.as_path()), "{id}");
        assert_eq!(sock_path(&dir), sock);
        assert!(seen.insert(sock), "{id} shares a socket");
    }
    // A daemon built later must find the host this one started: the name never changes.
    assert_eq!(
        sock_path(&hosts.join(LONG_IDS[0])),
        hosts.join(".s4e0b3f913757e1bf")
    );
    let short = hosts.join("t4066r21972-u-build");
    assert_eq!(sock_path(&short), short.join("sock"));
}

#[test]
fn hosts_with_long_ids_start_answer_and_leave_no_socket() {
    let (_d, r) = root();
    for id in LONG_IDS {
        // Longer still, so that the id does not fit under a short temporary directory either.
        let id = format!("{id}-{}", "x".repeat(MAX_SOCK_PATH));
        let info = spawn_host(&opts(&r, &id, "echo hi")).unwrap();
        assert_eq!(info.sock, sock_path(&info.dir));
        assert_eq!(info.sock.parent(), Some(r.as_path()));
        let (bytes, rec, _) = drain(&mut connect(&info.sock), 0);
        assert_eq!((rec.code, bytes.as_slice()), (0, b"hi\n".as_slice()));
    }
    // A stop reaches the host by its directory alone, as after a daemon restart.
    let id = "s".repeat(MAX_SOCK_PATH);
    let info = spawn_host(&opts(&r, &id, "sleep 600")).unwrap();
    assert!(stop_or_reap(&info.dir, 100, "test"));
    // A killed host cannot unlink its socket: reaping it does.
    let id = "k".repeat(MAX_SOCK_PATH);
    let info = spawn_host(&opts(&r, &id, "sleep 600")).unwrap();
    assert!(info.sock.exists());
    assert!(reap_dir(&info.dir).host_killed);
    assert!(!info.sock.exists(), "the socket was left behind");
}

#[test]
fn a_secret_reaches_the_command_without_being_a_host_argument() {
    let (_d, r) = root();
    let mut o = opts(&r, "a", "echo $X_TOKEN; ps -o args= -p $PPID");
    o.clear_env = true;
    o.env = vec![
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("X_TOKEN".into(), "s3cret".into()),
    ];
    let info = spawn_host(&o).unwrap();
    let (bytes, rec, _) = drain(&mut connect(&info.sock), 0);
    let out = String::from_utf8(bytes).unwrap();
    assert_eq!(rec.code, 0, "{out}");
    let (value, args) = out.split_once('\n').unwrap();
    assert_eq!(value, "s3cret");
    assert!(args.contains("--env-pass X_TOKEN"), "{args}");
    assert!(!args.contains("s3cret"), "{args}");
}

#[test]
fn no_env_value_is_a_host_argument_and_host_kv_holds_none() {
    let (_d, r) = root();
    let mut o = opts(
        &r,
        "a",
        "echo $SESSION_SOURCES_SECRET_KEY; ps -o args= -p $PPID",
    );
    o.clear_env = true;
    o.env = vec![
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("SESSION_SOURCES_SECRET_KEY".into(), "sentinel".into()),
    ];
    let info = spawn_host(&o).unwrap();
    let (bytes, rec, _) = drain(&mut connect(&info.sock), 0);
    let out = String::from_utf8(bytes).unwrap();
    assert_eq!(rec.code, 0, "{out}");
    let (value, args) = out.split_once('\n').unwrap();
    assert_eq!(value, "sentinel");
    assert!(
        args.contains("--env-pass SESSION_SOURCES_SECRET_KEY"),
        "{args}"
    );
    assert!(!args.contains("sentinel"), "{args}");
    let kv = std::fs::read_to_string(r.join("a").join("host.kv")).unwrap_or_default();
    assert!(!kv.contains("sentinel"), "{kv}");
}

#[test]
fn a_dead_hosts_recorded_descendants_are_reaped_and_a_live_hosts_are_not() {
    use mason_step_host::registry::{read_tree, reap_leftovers};
    let (_d, r) = root();
    let script = "perl -e '$|=1; setpgrp(0,0); print qq($$\\n); sleep 600' & wait";
    let info = spawn_host(&opts(&r, "a", script)).unwrap();
    let dir = r.join("a");
    let mut c = connect(&info.sock);
    c.attach(0).unwrap();
    let mut out = vec![];
    while !out.contains(&b'\n') {
        if let Event::Data { bytes, .. } = c.next_event().unwrap() {
            out.extend(bytes);
        }
    }
    let escaped: u32 = String::from_utf8(out).unwrap().trim().parse().unwrap();
    wait_until("the host to record it", || {
        read_tree(&dir).iter().any(|e| e.pid == escaped)
    });
    // While the host runs, its tree is its own business.
    assert_eq!(reap_leftovers(&dir, Duration::from_millis(100)), 0);
    assert!(pid_alive(escaped));
    // Kill the host without its stop path: the escaped process is reparented to init.
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(info.host_pid as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    wait_until("the host to die", || {
        !pid_alive(info.host_pid) || mason_step_host::registry::is_zombie(info.host_pid)
    });
    assert!(reap_leftovers(&dir, Duration::from_millis(500)) >= 1);
    wait_until("the descendant to go", || {
        !pid_alive(escaped) || mason_step_host::registry::is_zombie(escaped)
    });
}

/// Memory as the tests below want it: every `sleep` of the machine uses 5000 MB, the rest 10.
/// Only processes of the host's own command are ever looked at.
fn sleep_is_huge() -> Reader {
    Reader {
        footprint: |pid| {
            let huge = mason_platform::memory::program(pid).is_some_and(|p| p.ends_with("sleep"));
            Some(if huge { 5000 } else { 10 } * 1024 * 1024)
        },
        ..Reader::default()
    }
}

fn measured(dir: &Path, script: &str, limit_mb: u64, agent: bool) -> std::thread::JoinHandle<()> {
    let mut cfg = in_process(dir, Duration::from_secs(60));
    cfg.cmd = vec!["sh".into(), "-c".into(), script.into()];
    cfg.memory_limit_mb = limit_mb;
    cfg.agent = agent;
    std::thread::spawn(move || {
        run_measuring(
            cfg,
            mason_platform::process::read_table,
            || {},
            sleep_is_huge(),
        )
        .unwrap()
    })
}

#[test]
fn a_process_over_the_memory_limit_ends_its_step_and_is_named() {
    let (_d, r) = root();
    let dir = r.join("a");
    // Without the limit this would run for an hour, and `after` would be printed.
    let script = "echo 'test pictures::every_pixel ... '; sleep 3600; echo after; sleep 3600";
    let host = measured(&dir, script, 4000, false);
    wait_until("the exit record", || dir.join("exit.kv").exists());

    let stop = Stop::of_step(&dir).expect("a recorded stop");
    assert_eq!(stop.used_mb, 5000);
    assert_eq!(stop.why, memory::Why::Limit { limit_mb: 4000 });
    assert!(stop.program.ends_with("sleep"), "{stop:?}");
    assert_eq!(stop.last_test.as_deref(), Some("pictures::every_pixel"));
    wait_until("the process to be gone", || !pid_alive(stop.pid));

    let mut c = connect(&dir.join("sock"));
    let (out, rec, _) = drain(&mut c, 0);
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains("step-host: stopped at the memory limit: sleep"),
        "{out}"
    );
    assert_ne!((rec.code, rec.signal), (0, 0), "not a pass");
    c.release().unwrap();
    host.join().unwrap();
}

#[test]
fn a_step_under_its_limit_or_without_one_is_left_alone() {
    for (id, limit_mb) in [("under", 6000), ("off", 0)] {
        let (_d, r) = root();
        let dir = r.join(id);
        let host = measured(&dir, "sleep 3; echo done", limit_mb, false);
        wait_until("the exit record", || dir.join("exit.kv").exists());
        let mut c = connect(&dir.join("sock"));
        let (out, rec, _) = drain(&mut c, 0);
        assert_eq!((out.as_slice(), rec.code), (&b"done\n"[..], 0), "{id}");
        assert_eq!(Stop::read(&dir), None, "{id}");
        c.release().unwrap();
        host.join().unwrap();
    }
}

#[test]
fn an_agents_session_goes_on_without_the_process_over_the_limit() {
    let (_d, r) = root();
    let dir = r.join("agent-1");
    let host = measured(&dir, "sleep 3600; echo going on", 4000, true);
    wait_until("the exit record", || dir.join("exit.kv").exists());
    assert!(Stop::read(&dir).is_some_and(|s| s.pid > 0));
    assert_eq!(Stop::of_step(&dir), None, "its result still counts");
    let mut c = connect(&dir.join("sock"));
    let (out, rec, _) = drain(&mut c, 0);
    // A shell may say that its child was killed; MASON itself adds nothing.
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.ends_with("going on\n") && !out.contains("step-host"),
        "{out}"
    );
    assert_eq!(rec.code, 0);
    c.release().unwrap();
    host.join().unwrap();
}

#[test]
fn the_launcher_hands_the_suites_limit_to_the_host() {
    let (_d, r) = root();
    // No process fits in 1 MB, so the real reading of the shell is over it.
    let mut o = opts(&r, "a", "while :; do sleep 0.2; done");
    o.env = vec![(memory::LIMIT_ENV.into(), "1".into())];
    spawn_host(&o).unwrap();
    let dir = r.join("a");
    wait_until("the exit record", || dir.join("exit.kv").exists());
    let stop = Stop::of_step(&dir).expect("a recorded stop");
    assert_eq!(stop.why, memory::Why::Limit { limit_mb: 1 });
}
