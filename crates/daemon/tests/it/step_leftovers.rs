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
        agent: false,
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

use mason_daemon::test_orphans::{parse, pass, Machine, Proc, FOLDER_AGE};
use std::cell::RefCell;
use std::path::PathBuf;
use std::time::SystemTime;

/// A process list the test gives. Signals are only recorded; TERM ends a process unless it is
/// `stubborn`.
#[derive(Default)]
struct Listed {
    rows: RefCell<Vec<Proc>>,
    stubborn: Vec<u32>,
    open: Vec<PathBuf>,
    signals: RefCell<Vec<(u32, bool)>>,
}

impl Machine for Listed {
    fn processes(&self) -> Option<Vec<Proc>> {
        Some(self.rows.borrow().clone())
    }
    fn process(&self, pid: u32) -> Option<Proc> {
        self.rows.borrow().iter().find(|p| p.pid == pid).cloned()
    }
    fn signal(&self, pid: u32, kill: bool) {
        self.signals.borrow_mut().push((pid, kill));
        if kill || !self.stubborn.contains(&pid) {
            self.rows.borrow_mut().retain(|p| p.pid != pid);
        }
    }
    fn open_paths(&self) -> Option<Vec<PathBuf>> {
        Some(self.open.clone())
    }
    fn pause(&self) {}
}

/// A three-hour-old orphan of user 501 running `masond --data-dir <dir>`.
fn daemon_row(pid: u32, dir: &Path) -> Proc {
    Proc {
        pid,
        ppid: 1,
        uid: 501,
        age_s: 3 * 3600,
        name: "/x/Application Support/target/debug/masond".into(),
        command: format!(
            "/x/Application Support/target/debug/masond --port 0 --data-dir {} --sweep-ms 1",
            dir.display()
        ),
    }
}

fn folder(tmp: &Path, name: &str) -> PathBuf {
    let dir = tmp.join(name);
    std::fs::create_dir_all(dir.join("d")).unwrap();
    dir
}

#[test]
fn an_orphaned_test_daemon_is_stopped_and_its_folder_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    let polite = folder(t, "mason-s73.aaaaaa");
    let stubborn = folder(t, "mason-s74.bbbbbb");
    let uid = own_uid(t);
    let row = |pid, dir: &Path| Proc {
        uid,
        ..daemon_row(pid, &dir.join("d"))
    };
    let m = Listed {
        rows: RefCell::new(vec![row(10, &polite), row(11, &stubborn)]),
        stubborn: vec![11],
        ..Default::default()
    };
    let (stopped, removed) = pass(&m, t, uid, 99, SystemTime::now());
    assert_eq!(stopped, vec![10, 11]);
    assert_eq!(*m.signals.borrow(), [(10, false), (11, false), (11, true)]);
    assert_eq!(removed.len(), 2, "{removed:?}");
    assert!(!polite.exists() && !stubborn.exists());

    // A folder nothing runs in goes after a day.
    let unused = folder(t, "mason-s75.cccccc");
    let none = Listed::default();
    assert!(pass(&none, t, uid, 99, SystemTime::now())
        .1
        .is_empty());
    let later = SystemTime::now() + FOLDER_AGE + Duration::from_secs(60);
    assert_eq!(pass(&none, t, uid, 99, later).1, vec![unused]);

    // `ps` lines become rows, a program path with spaces kept whole.
    assert_eq!(
        parse(
            "   10 /a b/masond\n",
            "   10     1   501 1-00:00:00 /a b/masond --data-dir /tmp/mason-s73.x/d\n"
        ),
        [Proc {
            pid: 10,
            ppid: 1,
            uid: 501,
            age_s: 86400,
            name: "/a b/masond".into(),
            command: "/a b/masond --data-dir /tmp/mason-s73.x/d".into(),
        }]
    );
}

/// The user who owns what the test creates.
fn own_uid(path: &Path) -> u32 {
    std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(path).unwrap())
}

#[test]
fn a_daemon_with_another_data_folder_or_a_living_parent_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    let uid = own_uid(t);
    let kept = folder(t, "mason-s73.aaaaaa");
    let other = folder(t, "mason-other");
    let open = folder(t, "mason-s76.dddddd");
    let base = |pid| {
        let mut p = daemon_row(pid, &kept.join("d"));
        p.uid = uid;
        p
    };
    let elsewhere = |pid, dir: &Path| {
        let mut p = daemon_row(pid, dir);
        p.uid = uid;
        p
    };
    let mut parented = base(10);
    parented.ppid = 500;
    let mut young = base(11);
    young.age_s = 3600;
    let mut someone_else = base(12);
    someone_else.uid = uid + 1;
    let mut not_masond = base(13);
    not_masond.name = "/bin/sleep".into();
    let mut twice = base(14);
    twice.command.push_str(" --data-dir /home/me/.mason");
    let rows = vec![
        parented,
        young,
        someone_else,
        not_masond,
        twice,
        elsewhere(15, &other.join("d")),
        elsewhere(16, Path::new("/home/me/.local/share/mason")),
        elsewhere(17, &kept.join("../mason-other/d")),
        // The pass's own process.
        base(99),
    ];
    let m = Listed {
        rows: RefCell::new(rows),
        open: vec![open.join("masond.log")],
        ..Default::default()
    };
    let later = SystemTime::now() + FOLDER_AGE + Duration::from_secs(60);
    let (stopped, removed) = pass(&m, t, uid, 99, later);
    assert!(stopped.is_empty() && removed.is_empty(), "{removed:?}");
    assert!(m.signals.borrow().is_empty());
    assert!(kept.exists() && other.exists() && open.exists());
}
