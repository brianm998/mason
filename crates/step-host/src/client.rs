// SPDX-License-Identifier: GPL-3.0-or-later

//! The controller's side: connect to a host, attach from a byte offset, and
//! fall back to the files on disk when the host is already gone.

use crate::protocol::{self, Frame, ProtoError};
use crate::registry::{self, ExitRecord};
use mason_platform::net::UnixStream;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

#[derive(Debug)]
pub enum ClientError {
    Io(io::Error),
    Proto(ProtoError),
    /// The host refused the Hello (no common protocol version).
    Rejected(String),
    /// The controller detached, leaving the host and its journal available for recovery.
    Detached,
    /// The host is gone without an exit record; carries the bytes salvaged.
    HostLost {
        collected: u64,
    },
}

impl From<io::Error> for ClientError {
    fn from(e: io::Error) -> Self {
        ClientError::Io(e)
    }
}

impl From<ProtoError> for ClientError {
    fn from(e: ProtoError) -> Self {
        ClientError::Proto(e)
    }
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for ClientError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Data { offset: u64, bytes: Vec<u8> },
    Exit(ExitRecord),
    Heartbeat { seq: u64, at_ms: u64 },
}

/// How long the handshake may wait for the host to read or answer.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

pub struct HostClient {
    stream: UnixStream,
    pub version: u16,
    pub host_pid: u32,
    pub child_pid: u32,
}

impl HostClient {
    /// Offer protocol versions `min..=max` (use [`protocol::PREVIOUS`] and
    /// [`protocol::CURRENT`] normally).
    pub fn connect(sock: &Path, min: u16, max: u16, name: &str) -> Result<HostClient, ClientError> {
        let mut stream = UnixStream::connect(sock)?;
        // A host that accepts but never answers (a stalled disk behind its lock) must not
        // hold the caller for ever: the handshake has its own limit.
        stream.set_read_timeout(Some(HELLO_TIMEOUT))?;
        stream.set_write_timeout(Some(HELLO_TIMEOUT))?;
        protocol::write_frame(
            &mut stream,
            &Frame::Hello {
                min,
                max,
                name: name.into(),
            },
        )?;
        match protocol::read_frame(&mut stream)? {
            Frame::HelloAck {
                version,
                host_pid,
                child_pid,
            } => {
                stream.set_read_timeout(None)?;
                stream.set_write_timeout(None)?;
                Ok(HostClient {
                    stream,
                    version,
                    host_pid,
                    child_pid,
                })
            }
            Frame::Reject { reason } => Err(ClientError::Rejected(reason)),
            f => Err(ClientError::Proto(ProtoError::Bad(format!(
                "unexpected {f:?}"
            )))),
        }
    }

    pub fn attach(&mut self, offset: u64) -> Result<(), ClientError> {
        Ok(protocol::write_frame(
            &mut self.stream,
            &Frame::Attach { offset },
        )?)
    }

    pub fn stop(&mut self, grace_ms: u32) -> Result<(), ClientError> {
        Ok(protocol::write_frame(
            &mut self.stream,
            &Frame::Stop { grace_ms },
        )?)
    }

    /// Tell the host the result is safely collected, so it can go away.
    pub fn release(&mut self) -> Result<(), ClientError> {
        Ok(protocol::write_frame(&mut self.stream, &Frame::Release)?)
    }

    pub fn next_event(&mut self) -> Result<Event, ClientError> {
        event(protocol::read_frame(&mut self.stream)?)
    }

    /// Read the next frame while the controller is running. Retry socket timeouts within
    /// each read, so resuming a partial frame never consumes its tail as a new header.
    pub fn next_event_until(&mut self, stop: &dyn Fn() -> bool) -> Result<Event, ClientError> {
        self.stream
            .set_read_timeout(Some(Duration::from_millis(200)))?;
        let frame = protocol::read_frame(&mut ControllerRead {
            stream: &mut self.stream,
            stop,
        });
        if stop() {
            return Err(ClientError::Detached);
        }
        event(frame?)
    }
}

struct ControllerRead<'a> {
    stream: &'a mut UnixStream,
    stop: &'a dyn Fn() -> bool,
}

impl Read for ControllerRead<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while !(self.stop)() {
            match self.stream.read(buf) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                result => return result,
            }
        }
        Err(io::Error::from(io::ErrorKind::ConnectionAborted))
    }
}

fn event(frame: Frame) -> Result<Event, ClientError> {
    match frame {
        Frame::Data { offset, bytes } => Ok(Event::Data { offset, bytes }),
        Frame::Exit {
            code,
            signal,
            output_len,
        } => Ok(Event::Exit(ExitRecord {
            code,
            signal,
            output_len,
            ended_ms: 0,
        })),
        Frame::Heartbeat { seq, at_ms } => Ok(Event::Heartbeat { seq, at_ms }),
        Frame::Reject { reason } => Err(ClientError::Rejected(reason)),
        f => Err(ClientError::Proto(ProtoError::Bad(format!(
            "unexpected {f:?}"
        )))),
    }
}

fn write_exit(path: &Path, rec: &ExitRecord) -> io::Result<()> {
    registry::write_kv(
        path,
        &[
            ("code", rec.code.to_string()),
            ("signal", rec.signal.to_string()),
        ],
    )
}

/// How many times [`stop_or_reap`] tries to reach a host, and how long it waits between tries.
const STOP_TRIES: u32 = 20;
const STOP_PAUSE: std::time::Duration = std::time::Duration::from_millis(250);

/// Stop the command under the host in `dir` (the host stops its whole process group and every
/// descendant it can find), so that a job that ends early cannot leave its processes behind.
///
/// A stop is one frame on the host's socket. Every caller used to connect once and, if that
/// failed (the host busy, its socket not yet back after a stall), give up in silence: the
/// command then ran on, and a cancelled or timed-out job left its test binaries running for
/// hours. This tries a few times while the host's socket exists, and when the host cannot be
/// reached at all it kills what is verifiably the recorded command and host instead
/// ([`registry::reap_dir_by`] signals nothing it cannot match to the registry's record, so a
/// host that has already gone and a recycled pid are both left alone). `who` names the sender
/// in the host's `kills` ledger. Returns `true` when the host was asked to stop the command.
pub fn stop_or_reap(dir: &Path, grace_ms: u32, who: &str) -> bool {
    let sock = crate::host::sock_path(dir);
    for k in 0..STOP_TRIES {
        if let Ok(mut c) = HostClient::connect(&sock, protocol::PREVIOUS, protocol::CURRENT, who) {
            if c.stop(grace_ms).is_ok() {
                registry::note_stop(dir, who, "sent to the host");
                return true;
            }
        }
        // No socket: the host is gone (or never came up), and waiting will not bring it back.
        if sock.symlink_metadata().is_err() || k + 1 == STOP_TRIES {
            break;
        }
        std::thread::sleep(STOP_PAUSE);
    }
    registry::note_stop(dir, who, "the host did not answer; reaping it");
    registry::reap_dir_by(dir, who);
    false
}

/// Is `received` a copy of the start of the output of the host in `host_dir`? A log that was
/// never written is one; a host with no journal has nothing to compare it with, and counts too.
fn copy_of_journal(host_dir: &Path, received: &Path) -> io::Result<bool> {
    let open = |p: &Path| match File::open(p) {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    };
    let (Some(mut log), Some(journal)) = (open(received)?, open(&host_dir.join("journal"))?) else {
        return Ok(true);
    };
    let mut ours = vec![0u8; protocol::DATA_CHUNK];
    let mut theirs = vec![0u8; protocol::DATA_CHUNK];
    let mut at = 0u64;
    loop {
        let n = log.read(&mut ours)?;
        if n == 0 {
            return Ok(true);
        }
        match mason_platform::fs::read_exact_at(&journal, &mut theirs[..n], at) {
            Ok(()) if ours[..n] == theirs[..n] => at += n as u64,
            Ok(()) => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(false),
            Err(e) => return Err(e),
        }
    }
}

/// Take away a `received` log, and its `exit_path`, that the host in `host_dir` did not write:
/// an earlier run under the same name left it (on a node, on GitHub, or under a host since gone),
/// and collecting from its length would be refused, or would join two runs' output. A log that
/// this host's journal starts with is a collection to go on with, and is left alone. Says whether
/// it removed one. A caller that reads the log before collecting calls this first.
pub fn drop_foreign_log(host_dir: &Path, received: &Path, exit_path: &Path) -> io::Result<bool> {
    if registry::HostInfo::read(host_dir).is_err() || copy_of_journal(host_dir, received)? {
        return Ok(false);
    }
    for p in [exit_path, received] {
        match fs::remove_file(p) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(true)
}

/// The connection to collect from, attached at `offset`; none when there is no host to read.
/// A host that has been released can exit between its HelloAck and our Attach, so an Attach it
/// will not take is a host gone mid-stream: the caller reads what it left on disk.
fn attached(live: Result<HostClient, ClientError>, offset: u64) -> Option<HostClient> {
    let mut c = live.ok()?;
    c.attach(offset).ok()?;
    Some(c)
}

/// Bring `received` up to date with the host's output and report how the
/// child ended. Resumes from `received`'s current length, so it can be called
/// again after the controller itself was killed at any point; a `received` that
/// this host did not write is replaced ([`drop_foreign_log`]). Writes the exit
/// status to `exit_path` once everything is in `received`.
///
/// Uses the socket when the host is up, and the files on disk when it isn't.
pub fn collect_to_file(
    host_dir: &Path,
    received: &Path,
    exit_path: &Path,
) -> Result<ExitRecord, ClientError> {
    collect_to_file_observed(host_dir, received, exit_path, &mut |_, _| {})
}

/// [`collect_to_file`], calling `observe(offset, bytes)` for every chunk as it
/// is written (from the live stream or from the journal on disk), so a caller
/// can count the output as it arrives without reading the file again.
pub fn collect_to_file_observed(
    host_dir: &Path,
    received: &Path,
    exit_path: &Path,
    observe: &mut dyn FnMut(u64, &[u8]),
) -> Result<ExitRecord, ClientError> {
    collect_to_file_until(host_dir, received, exit_path, observe, None)
}

/// As with [collect_to_file_observed], but an optional shutdown predicate allows
/// the controller to detach without recording an exit or stopping the host.
pub fn collect_to_file_until(
    host_dir: &Path,
    received: &Path,
    exit_path: &Path,
    observe: &mut dyn FnMut(u64, &[u8]),
    stop: Option<&dyn Fn() -> bool>,
) -> Result<ExitRecord, ClientError> {
    if stop.is_some_and(|stop| stop()) {
        return Err(ClientError::Detached);
    }
    drop_foreign_log(host_dir, received, exit_path)?;
    let mut out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(received)?;
    let mut have = fs::metadata(received)?.len();
    let info = registry::HostInfo::read(host_dir)?;

    let live = HostClient::connect(
        &info.sock,
        protocol::PREVIOUS,
        protocol::CURRENT,
        "step-host-ctl",
    );
    if let Some(mut c) = attached(live, have) {
        loop {
            let next = match stop {
                Some(stop) => c.next_event_until(stop),
                None => c.next_event(),
            };
            match next {
                Ok(Event::Data { offset, bytes }) => {
                    if offset != have {
                        return Err(
                            ProtoError::Bad(format!("gap: wanted {have}, got {offset}")).into()
                        );
                    }
                    out.write_all(&bytes)?;
                    observe(have, &bytes);
                    have += bytes.len() as u64;
                }
                Ok(Event::Heartbeat { .. }) => {}
                Ok(Event::Exit(mut rec)) => {
                    if have != rec.output_len {
                        return Err(ProtoError::Bad(format!(
                            "exit at {} but have {have}",
                            rec.output_len
                        ))
                        .into());
                    }
                    rec.ended_ms = ExitRecord::read(host_dir).map_or(0, |r| r.ended_ms);
                    out.sync_all()?;
                    write_exit(exit_path, &rec)?;
                    let _ = c.release();
                    return Ok(rec);
                }
                // The host went away mid-stream: fall through to the disk path.
                Err(ClientError::Proto(ProtoError::Io(_))) => break,
                Err(e) => return Err(e),
            }
        }
    }

    // Host not reachable: read what it left on disk.
    if stop.is_some_and(|stop| stop()) {
        return Err(ClientError::Detached);
    }
    match ExitRecord::read(host_dir) {
        Ok(rec) => {
            while have < rec.output_len {
                let want = ((rec.output_len - have) as usize).min(protocol::DATA_CHUNK);
                let bytes = registry::read_journal(host_dir, have, want)?;
                if bytes.is_empty() {
                    return Err(ClientError::Io(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "journal shorter than exit record",
                    )));
                }
                out.write_all(&bytes)?;
                observe(have, &bytes);
                have += bytes.len() as u64;
            }
            out.sync_all()?;
            write_exit(exit_path, &rec)?;
            Ok(rec)
        }
        Err(_) => {
            let before = have;
            loop {
                let bytes = registry::read_journal(host_dir, have, protocol::DATA_CHUNK)?;
                if bytes.is_empty() {
                    break;
                }
                out.write_all(&bytes)?;
                observe(have, &bytes);
                have += bytes.len() as u64;
            }
            Err(ClientError::HostLost {
                collected: have - before,
            })
        }
    }
}

#[cfg(test)]
mod handshake_tests {
    use super::*;

    #[test]
    fn a_host_that_accepts_but_never_answers_fails_connect() {
        let dir = std::env::temp_dir().join(format!("sh-hello-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("sock");
        let listener = mason_platform::net::UnixListener::bind(&sock).unwrap();
        let t = std::thread::spawn(move || {
            // Accept and hold the connection open without a word.
            let held = listener.accept().map(|(s, _)| s);
            std::thread::sleep(HELLO_TIMEOUT + Duration::from_secs(1));
            drop(held);
        });
        let r = HostClient::connect(&sock, protocol::PREVIOUS, protocol::CURRENT, "test");
        assert!(r.is_err());
        t.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_host_gone_before_the_attach_is_left_for_the_files_on_disk() {
        let (stream, _host) = std::os::unix::net::UnixStream::pair().unwrap();
        // The handshake is done, and the Attach cannot be written.
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let client = HostClient {
            stream,
            version: protocol::CURRENT,
            host_pid: 1,
            child_pid: 1,
        };
        assert!(attached(Ok(client), 0).is_none());
    }
}
