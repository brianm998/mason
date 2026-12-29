// SPDX-License-Identifier: GPL-3.0-or-later

//! The step host: one detached process per running step. It owns the child,
//! journals its output to a file, and serves controllers over a unix socket.
//! If the controller (the daemon) dies, the host keeps running and keeps
//! journaling; a new controller reattaches by byte offset.

use crate::memory::{self, Reader};
use crate::protocol::{self, Frame, ProtoError, DATA_CHUNK};
use crate::registry::{now_ms, proc_start, write_kv, ExitRecord};
use mason_platform::net::{UnixListener, UnixStream};
use mason_platform::process::{self, Signal};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Longest socket path we accept (macOS limits `sun_path` to 104 bytes).
pub const MAX_SOCK_PATH: usize = 100;

/// Where the host whose directory is `dir` (`<root>/<id>`) listens. Every binder and every
/// client asks here, so it depends on nothing but the path: a restarted or newer daemon finds the
/// same socket. It is `<dir>/sock`; when that is over [`MAX_SOCK_PATH`] (a long id), it is
/// `<root>/.s<16 hex digits>`, a hash of the id, so its length does not grow with the id. When
/// not even that fits, `<dir>/sock` is returned for [`check_sock_path`] to refuse.
pub fn sock_path(dir: &Path) -> PathBuf {
    let plain = dir.join("sock");
    if plain.as_os_str().len() <= MAX_SOCK_PATH {
        return plain;
    }
    let (Some(root), Some(id)) = (dir.parent(), dir.file_name()) else {
        return plain;
    };
    // FNV-1a, written out: `DefaultHasher` may change with the toolchain, and this may not.
    let hash = id
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    let short = root.join(format!(".s{hash:016x}"));
    if short.as_os_str().len() <= MAX_SOCK_PATH {
        short
    } else {
        plain
    }
}

/// How often a host looks at its step's process tree and records it.
const TREE_EVERY: Duration = Duration::from_secs(2);

/// How long the rest of a step has to end after one of its processes was killed for its memory.
const MEMORY_GRACE_MS: u32 = 2000;

/// How often a host whose command has ended looks whether its directory is still there.
const DIR_EVERY: Duration = Duration::from_secs(1);

/// Refuse a host socket path that is over [`MAX_SOCK_PATH`], naming it and its length.
pub fn check_sock_path(sock: &Path) -> io::Result<()> {
    let len = sock.as_os_str().len();
    if len > MAX_SOCK_PATH {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "socket path too long: {len} characters, and the limit is {MAX_SOCK_PATH}: {} \
                 (use a shorter data directory)",
                sock.display()
            ),
        ));
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct HostConfig {
    pub dir: PathBuf,
    pub id: String,
    pub cmd: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    /// Start the child with an empty environment plus `env`, not ours.
    pub clear_env: bool,
    /// The child's standard input (a file), or none.
    pub stdin: Option<PathBuf>,
    /// How long to wait for a controller to collect the result after the
    /// child exits before the host goes away (files stay on disk).
    pub linger: Duration,
    pub heartbeat: Duration,
    /// The most real memory one process of the command may use, in MB. 0: no limit.
    pub memory_limit_mb: u64,
    /// The command is an agent's session: a process over the limit is ended without it.
    pub agent: bool,
}

#[derive(Default)]
struct St {
    size: u64,
    eof: bool,
    exit: Option<ExitRecord>,
    release: bool,
    /// The step's process tree as last looked at.
    tree: process::TreeSnapshot,
}

struct Shared {
    m: Mutex<St>,
    cv: Condvar,
    cfg: HostConfig,
    child_pid: u32,
    journal_path: PathBuf,
}

fn lock(s: &Shared) -> std::sync::MutexGuard<'_, St> {
    s.m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The `MASON_*` variables that steer a gate: which tests run, whether a run counts as a task's,
/// the budget and the result files. Only the daemon sets them for a child, in its `env`; a value
/// that reaches the host from the launcher's own environment is removed, so a step, a shell
/// profile or the daemon's parent cannot turn a gate off (#2641).
pub const PINNED_ENV: &[&str] = &[
    "MASON_TASK",
    "MASON_TASK_CACHE",
    "MASON_STEP",
    "MASON_ATTEMPT",
    "MASON_HELD",
    "MASON_RESULT_FILE",
    "MASON_PROGRESS_FILE",
    "MASON_TESTS_ALREADY_RAN",
    "MASON_EXIT_IN_CHECK",
    "MASON_EXIT_CACHE",
    "MASON_EXIT_TREE_KEY",
    "MASON_EXIT_SCRIPT_LIMIT_S",
    "MASON_RUN_BUDGET_S",
    "MASON_RUN_BUDGET_MARGIN_S",
    "MASON_RUN_BUDGET_FLOOR_S",
    crate::memory::LIMIT_ENV,
];

pub fn run(cfg: HostConfig) -> io::Result<()> {
    // Our own session: no controlling terminal, and the launcher's death or
    // terminal closing can't signal us. Fails harmlessly if already a leader.
    let _ = process::detach_session();
    run_reading(cfg, process::read_table, || {})
}

/// [`run`] in the caller's own session, with the process table read by `table`, so a test can
/// count the reads, and `accepted` called each time the listener's `accept` returns, so a test can
/// see that it is not polled.
#[doc(hidden)]
pub fn run_reading(
    cfg: HostConfig,
    table: fn() -> Vec<process::ProcEntry>,
    accepted: fn(),
) -> io::Result<()> {
    run_measuring(cfg, table, accepted, Reader::default())
}

/// [`run_reading`] with the step's memory read by `memory`.
#[doc(hidden)]
pub fn run_measuring(
    cfg: HostConfig,
    table: fn() -> Vec<process::ProcEntry>,
    accepted: fn(),
    memory: Reader,
) -> io::Result<()> {
    fs::create_dir_all(&cfg.dir)?;
    let sock_path = sock_path(&cfg.dir);
    check_sock_path(&sock_path)?;
    let journal_path = cfg.dir.join("journal");
    let journal = OpenOptions::new()
        .create_new(true)
        .append(true)
        .open(&journal_path)?;
    let _ = fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path)?;

    let (reader, writer) = io::pipe()?;
    let mut cmd = Command::new(&cfg.cmd[0]);
    let stdin = match &cfg.stdin {
        Some(p) => Stdio::from(File::open(p).map_err(|e| {
            io::Error::new(e.kind(), format!("cannot open stdin {}: {e}", p.display()))
        })?),
        None => Stdio::null(),
    };
    cmd.args(&cfg.cmd[1..])
        .stdin(stdin)
        .stdout(writer.try_clone()?)
        .stderr(writer);
    if let Some(c) = &cfg.cwd {
        cmd.current_dir(c);
    }
    if cfg.clear_env {
        cmd.env_clear();
    }
    for k in PINNED_ENV {
        cmd.env_remove(k);
    }
    cmd.envs(cfg.env.iter().map(|(k, v)| (k, v)));
    let spawned = process::spawn_group(&mut cmd);
    drop(cmd); // closes our copies of the pipe's write end

    let mut initial_len = 0u64;
    let (child, child_pid) = match spawned {
        Ok(c) => {
            let pid = c.id();
            (Some(c), pid)
        }
        Err(e) => {
            let msg = format!("step-host: failed to start {:?}: {e}\n", cfg.cmd);
            (&journal).write_all(msg.as_bytes())?;
            initial_len = msg.len() as u64;
            (None, 0)
        }
    };

    let shared = Arc::new(Shared {
        m: Mutex::new(St {
            size: initial_len,
            ..St::default()
        }),
        cv: Condvar::new(),
        cfg: cfg.clone(),
        child_pid,
        journal_path: journal_path.clone(),
    });

    // First heartbeat before the record appears, so anyone who finds the host
    // also finds a heartbeat.
    write_heartbeat(&cfg);
    write_kv(
        &cfg.dir.join("host.kv"),
        &[
            ("id", cfg.id.clone()),
            ("host_pid", std::process::id().to_string()),
            ("child_pid", child_pid.to_string()),
            (
                "host_start",
                proc_start(std::process::id()).unwrap_or_default(),
            ),
            (
                "child_start",
                if child_pid > 0 {
                    proc_start(child_pid).unwrap_or_default()
                } else {
                    String::new()
                },
            ),
            ("sock", sock_path.display().to_string()),
            ("started_ms", now_ms().to_string()),
            ("heartbeat_ms", cfg.heartbeat.as_millis().to_string()),
            ("agent", cfg.agent.to_string()),
        ],
    )?;

    // Pump: child output -> journal, then wake streamers.
    {
        let s = shared.clone();
        let mut journal = journal.try_clone()?;
        let mut reader = reader;
        thread::spawn(move || {
            let mut buf = vec![0u8; DATA_CHUNK];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if journal.write_all(&buf[..n]).is_err() {
                            break;
                        }
                        lock(&s).size += n as u64;
                        s.cv.notify_all();
                    }
                }
            }
            lock(&s).eof = true;
            s.cv.notify_all();
        });
    }

    // Set once `exit.kv` is on disk: from then on nobody needs the heartbeat.
    let recorded = Arc::new(AtomicBool::new(false));

    // Waiter: record the exit once the child is gone and its output drained.
    {
        let s = shared.clone();
        let journal = journal.try_clone()?;
        let recorded = recorded.clone();
        thread::spawn(move || {
            let (code, signal) = match child {
                Some(mut c) => match c.wait() {
                    Ok(st) => (
                        st.code().unwrap_or(-1),
                        process::exit_signal(&st).unwrap_or(0),
                    ),
                    Err(_) => (-1, 0),
                },
                None => (127, 0),
            };
            // Grandchildren holding the pipe open must not delay the record.
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut g = lock(&s);
            while !g.eof {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                g =
                    s.cv.wait_timeout(g, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
            }
            let rec = ExitRecord {
                code,
                signal,
                output_len: g.size,
                ended_ms: now_ms(),
            };
            let _ = journal.sync_all();
            // A record that could not be written leaves the heartbeat as the only sign
            // that this host, and so the result, is still here.
            recorded.store(rec.write(&s.cfg.dir).is_ok(), Ordering::SeqCst);
            g.exit = Some(rec);
            drop(g);
            s.cv.notify_all();
        });
    }

    // Heartbeat file, so a daemon that restarts can see this host is alive. It stops with one
    // more beat once the exit is on disk: every reader looks at the exit record first, and a
    // host waiting to be collected would otherwise rewrite the file for the whole linger.
    {
        let cfg = cfg.clone();
        thread::spawn(move || loop {
            thread::sleep(cfg.heartbeat);
            let last = recorded.load(Ordering::SeqCst);
            write_heartbeat(&cfg);
            if last {
                break;
            }
        });
    }

    // Record the step's process tree on disk as it grows, so that if this host dies without
    // running its stop path, the daemon can still find what the step left running (the
    // descendants are reparented to init and cannot be found by parent pid then). Ends with one
    // more look once the command has exited.
    let tree_thread = (child_pid > 0).then(|| {
        let s = shared.clone();
        thread::spawn(move || watch_tree(&s, table))
    });

    // Stop the step when one of its processes uses more memory than it may.
    if child_pid > 0 && cfg.memory_limit_mb > 0 {
        let s = shared.clone();
        let journal = journal.try_clone()?;
        thread::spawn(move || watch_memory(&s, &memory, journal));
    }

    // Connections are taken by a thread that blocks in `accept`, so an idle host does not wake.
    let closing = Arc::new(AtomicBool::new(false));
    // Never sent on: it disconnects when the accept thread ends.
    let (accepting, accept_ended) = channel::<()>();
    {
        let s = shared.clone();
        let closing = closing.clone();
        thread::spawn(move || {
            let _accepting = accepting;
            accept_connections(&listener, &s, &closing, accepted);
        });
    }

    // Wait for the command to exit, then until the result is collected or lingers out.
    let g = shared
        .cv
        .wait_while(lock(&shared), |g| g.exit.is_none())
        .unwrap_or_else(|e| e.into_inner());
    drop(g);
    linger(&shared);
    // A connection of our own gets the accept thread out of `accept`. The wait is bounded in
    // case the path no longer leads to our listener; the thread then goes with the process.
    closing.store(true, Ordering::SeqCst);
    if UnixStream::connect(&sock_path).is_ok() {
        let _ = accept_ended.recv_timeout(Duration::from_secs(1));
    }
    let _ = fs::remove_file(&sock_path);
    // The last look must be on disk before this process goes.
    if let Some(t) = tree_thread {
        let _ = t.join();
    }
    Ok(())
}

/// Wait to be released, for at most the linger time. A host whose own directory has been
/// removed leaves at once: nobody can find it, so nobody can collect from it.
fn linger(s: &Shared) {
    let since = Instant::now();
    let mut g = lock(s);
    while !g.release {
        let left = s.cfg.linger.saturating_sub(since.elapsed());
        if left.is_zero() {
            break;
        }
        g =
            s.cv.wait_timeout_while(g, left.min(DIR_EVERY), |g| !g.release)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        // Only a certain answer counts: a directory that cannot be looked at is still there.
        if matches!(s.cfg.dir.try_exists(), Ok(false)) {
            break;
        }
    }
}

/// Serve each connection on its own thread until `closing` is set and `accept` returns.
fn accept_connections(listener: &UnixListener, s: &Arc<Shared>, closing: &AtomicBool, seen: fn()) {
    loop {
        let next = listener.accept();
        seen();
        if closing.load(Ordering::SeqCst) {
            break;
        }
        match next {
            Ok((stream, _)) => {
                let s = s.clone();
                // A thread that cannot be started drops this connection, not the listener.
                let _ = thread::Builder::new().spawn(move || {
                    let _ = serve(stream, &s);
                });
            }
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn watch_tree(s: &Shared, table: fn() -> Vec<process::ProcEntry>) {
    let mut tree = process::TreeSnapshot::take_from(&table(), s.child_pid, &[]);
    let mut written = Vec::new();
    loop {
        if tree.entries() != written {
            written = tree.entries().to_vec();
            crate::registry::write_tree(&s.cfg.dir, &written);
        }
        let mut g = lock(s);
        g.tree = tree.clone();
        let (g, _) =
            s.cv.wait_timeout_while(g, TREE_EVERY, |g| g.exit.is_none())
                .unwrap_or_else(|e| e.into_inner());
        let exited = g.exit.is_some();
        drop(g);
        if exited {
            break;
        }
        tree.refresh_from(&table());
    }
    tree.finish_from(&table());
    if tree.entries() != written {
        crate::registry::write_tree(&s.cfg.dir, tree.entries());
    }
    lock(s).tree = tree;
}

/// Read the memory of the step's processes every [`memory::EVERY`] until the command has exited,
/// and stop the first that is over the limit. The stop is on disk, and in the journal, before
/// anything is killed: the exit that follows is then never read as a plain failure.
fn watch_memory(s: &Shared, reader: &Reader, mut journal: File) {
    let limit_mb = s.cfg.memory_limit_mb;
    loop {
        let g = lock(s);
        let (g, _) =
            s.cv.wait_timeout_while(g, memory::EVERY, |g| g.exit.is_none())
                .unwrap_or_else(|e| e.into_inner());
        if g.exit.is_some() {
            return;
        }
        let recorded = g.tree.entries().to_vec();
        drop(g);
        let Some((pid, used_mb)) = memory::largest(reader, s.child_pid, &recorded)
            .filter(|(_, used_mb)| *used_mb > limit_mb)
        else {
            continue;
        };
        // It must not grow while the stop is written down.
        let _ = process::signal_process(pid, Signal::Stop);
        let why = memory::Why::Limit { limit_mb };
        let stop = memory::Stop::new(why, pid, used_mb, &s.cfg.dir, !s.cfg.agent);
        let _ = stop.write(&s.cfg.dir);
        crate::registry::note_stop(&s.cfg.dir, "memory limit", &stop.text());
        if s.cfg.agent {
            // The session's output is a protocol, so nothing is added to it.
            memory::kill_tree(pid);
            continue;
        }
        {
            let mut g = lock(s);
            let msg = format!("\nstep-host: {}\n", stop.text());
            if g.exit.is_none() && journal.write_all(msg.as_bytes()).is_ok() {
                g.size += msg.len() as u64;
            }
        }
        s.cv.notify_all();
        memory::kill_tree(pid);
        stop_child(s, MEMORY_GRACE_MS);
        return;
    }
}

fn write_heartbeat(cfg: &HostConfig) {
    let tmp = cfg.dir.join("hb.tmp");
    if fs::write(&tmp, now_ms().to_string()).is_ok() {
        let _ = fs::rename(&tmp, cfg.dir.join("hb"));
    }
}

fn stop_child(s: &Shared, grace_ms: u32) {
    if s.child_pid == 0 {
        return;
    }
    let pg = s.child_pid;
    // Note the tree before signalling: once the child dies its descendants are
    // reparented to init and can no longer be found by parent pid, and one that
    // moved to its own process group is not reached by the group signal.
    // A child that has already exited is not looked up again: its pid may name another process.
    let (exited, recorded) = {
        let g = lock(s);
        (g.exit.is_some(), g.tree.clone())
    };
    let mut tree = if exited {
        recorded
    } else {
        process::TreeSnapshot::take(pg, &[])
    };
    let _ = process::signal_group(pg, Signal::Term);
    tree.signal(Signal::Term);
    let deadline = Instant::now() + Duration::from_millis(u64::from(grace_ms));
    let mut g = lock(s);
    while g.exit.is_none() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            drop(g);
            // The child is still there, so anything started meanwhile is findable.
            tree.refresh();
            let _ = process::signal_group(pg, Signal::Kill);
            tree.signal(Signal::Kill);
            return;
        }
        g =
            s.cv.wait_timeout(g, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
    }
    drop(g);
    // The child is gone; clean up anything it left in its group or that escaped it.
    let _ = process::signal_group(pg, Signal::Kill);
    tree.signal(Signal::Kill);
}

/// The handle a controller's commands are read from, without the handshake's read timeout.
///
/// Clearing the timeout is best effort: a controller that sends `Stop` closes at once, and macOS
/// then answers `setsockopt` with `EINVAL` while the frame is still unread. Giving up there lost
/// the stop, and the command ran on past its time limit. Nothing can block on a closed peer.
fn command_reader(stream: &UnixStream) -> io::Result<UnixStream> {
    let _ = stream.set_read_timeout(None);
    stream.try_clone()
}

fn serve(mut stream: UnixStream, s: &Arc<Shared>) -> Result<(), ProtoError> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let version = match protocol::read_frame(&mut stream)? {
        Frame::Hello { min, max, .. } => match protocol::negotiate(min, max) {
            Some(v) => v,
            None => {
                let reason = format!(
                    "no common protocol version: host speaks {}..={}, controller offered {min}..={max}",
                    protocol::PREVIOUS,
                    protocol::CURRENT
                );
                protocol::write_frame(&mut stream, &Frame::Reject { reason })?;
                return Ok(());
            }
        },
        _ => return Err(ProtoError::Bad("expected Hello".into())),
    };
    protocol::write_frame(
        &mut stream,
        &Frame::HelloAck {
            version,
            host_pid: std::process::id(),
            child_pid: s.child_pid,
        },
    )?;

    // Reader thread: Attach / Stop / Release arrive here, in any order.
    let mut rd = command_reader(&stream)?;
    let (tx, rx) = channel::<u64>();
    let closed = Arc::new(AtomicBool::new(false));
    {
        let s = s.clone();
        let closed = closed.clone();
        thread::spawn(move || {
            while let Ok(f) = protocol::read_frame(&mut rd) {
                match f {
                    Frame::Attach { offset } => {
                        let _ = tx.send(offset);
                    }
                    Frame::Stop { grace_ms } => {
                        let s = s.clone();
                        thread::spawn(move || stop_child(&s, grace_ms));
                    }
                    Frame::Release => {
                        lock(&s).release = true;
                        s.cv.notify_all();
                    }
                    _ => break,
                }
            }
            closed.store(true, Ordering::SeqCst);
            s.cv.notify_all();
        });
    }

    let mut off = match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(o) => o,
        Err(RecvTimeoutError::Timeout) => return Ok(()),
        Err(RecvTimeoutError::Disconnected) => return Ok(()),
    };
    let journal = File::open(&s.journal_path)?;
    if off > lock(s).size {
        protocol::write_frame(
            &mut stream,
            &Frame::Reject {
                reason: "offset beyond journal".into(),
            },
        )?;
        return Ok(());
    }

    let hb = s.cfg.heartbeat;
    let mut seq = 0u64;
    let mut last_hb = Instant::now();
    let mut exit_sent = false;
    loop {
        // Decide what to send under the lock, send outside it.
        let mut g = lock(s);
        let next = loop {
            if closed.load(Ordering::SeqCst) {
                return Ok(());
            }
            // Once the exit is recorded, its length is all there is to send: whatever a
            // grandchild prints later stays in the journal only.
            if g.exit.as_ref().map_or(g.size, |r| r.output_len) > off {
                break Some(Frame::Data {
                    offset: off,
                    bytes: vec![],
                });
            }
            if let (Some(rec), false) = (&g.exit, exit_sent) {
                break Some(Frame::Exit {
                    code: rec.code,
                    signal: rec.signal,
                    output_len: rec.output_len,
                });
            }
            if version >= 2 && last_hb.elapsed() >= hb {
                break None;
            }
            let wait = if version >= 2 {
                hb.saturating_sub(last_hb.elapsed())
            } else {
                Duration::from_millis(500)
            };
            g =
                s.cv.wait_timeout(g, wait.max(Duration::from_millis(5)))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
        };
        let size = g.exit.as_ref().map_or(g.size, |r| r.output_len);
        drop(g);
        match next {
            Some(Frame::Data { .. }) => {
                let n = ((size - off) as usize).min(DATA_CHUNK);
                let mut buf = vec![0u8; n];
                mason_platform::fs::read_exact_at(&journal, &mut buf, off)?;
                protocol::write_frame(
                    &mut stream,
                    &Frame::Data {
                        offset: off,
                        bytes: buf,
                    },
                )?;
                off += n as u64;
            }
            Some(exit) => {
                protocol::write_frame(&mut stream, &exit)?;
                exit_sent = true;
            }
            None => {
                seq += 1;
                protocol::write_frame(
                    &mut stream,
                    &Frame::Heartbeat {
                        seq,
                        at_ms: now_ms(),
                    },
                )?;
                last_hb = Instant::now();
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_stop_from_a_controller_that_already_closed_is_still_read() {
        let (host, mut controller) = std::os::unix::net::UnixStream::pair().unwrap();
        host.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        protocol::write_frame(&mut controller, &Frame::Stop { grace_ms: 7 }).unwrap();
        drop(controller);
        let mut rd = command_reader(&host).unwrap();
        assert!(matches!(
            protocol::read_frame(&mut rd),
            Ok(Frame::Stop { grace_ms: 7 })
        ));
    }
}
