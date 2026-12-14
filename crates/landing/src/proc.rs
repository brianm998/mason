// SPDX-License-Identifier: GPL-3.0-or-later

//! Child processes with a deadline. A child runs in its own process group, so on
//! expiry the whole group (git's helpers, a build's compilers) is killed, and the
//! caller learns it was the deadline and not the process that ended it.

#[cfg(not(unix))]
use std::io::Read;
use std::process::{Command, Output, Stdio};
#[cfg(not(unix))]
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub enum ProcError {
    /// The program could not be started.
    Spawn(std::io::Error),
    /// The deadline passed; the process group was killed. What it had said so far.
    TimedOut { stdout: Vec<u8>, stderr: Vec<u8> },
}

/// Where a child's output goes while it runs.
///
/// On Unix this is an unlinked temporary file for each stream, not a pipe read by a thread: a
/// helper that outlives the child (a daemon a gate script left running, a `sleep` a test
/// backgrounded) keeps a pipe's write end open, so the reader thread stayed blocked in `read`
/// for as long as the helper lived, two threads for every command run. The daemon tests run
/// thousands of commands in one process and macOS refuses new threads (EAGAIN) at its
/// per-process limit. A file never blocks anyone: what the child wrote is read once it ends.
#[cfg(unix)]
mod capture {
    use std::fs::File;
    use std::io::Read;
    use std::process::Stdio;
    pub struct Sink {
        reader: File,
    }

    /// Separate file descriptions keep the child's write offset independent of our reads.
    pub fn open() -> std::io::Result<(Stdio, Sink)> {
        let file = tempfile::NamedTempFile::new()?;
        let reader = file.reopen()?;
        let writer = file.into_file();
        Ok((Stdio::from(writer), Sink { reader }))
    }

    impl Sink {
        /// Everything written so far.
        pub fn take(&mut self) -> Vec<u8> {
            let mut v = Vec::new();
            if let Ok(meta) = self.reader.metadata() {
                let _ = (&mut self.reader).take(meta.len()).read_to_end(&mut v);
            }
            v
        }
    }
}

fn kill_group(pid: u32) {
    let _ = mason_platform::process::signal_group(pid, mason_platform::process::Signal::Kill);
}

/// Run `cmd` to its end or `limit`, whichever comes first. Stdin is closed.
#[cfg(unix)]
pub fn output(cmd: &mut Command, limit: Duration) -> Result<Output, ProcError> {
    let (out_to, mut out) = capture::open().map_err(ProcError::Spawn)?;
    let (err_to, mut err) = capture::open().map_err(ProcError::Spawn)?;
    cmd.stdin(Stdio::null()).stdout(out_to).stderr(err_to);
    let mut child = mason_platform::process::spawn_group(cmd).map_err(ProcError::Spawn)?;
    // The command holds the write ends now; ours are closed with `cmd`'s.
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    let pid = child.id();
    let end = Instant::now() + limit;
    let mut nap = Duration::from_millis(1);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if Instant::now() >= end => break None,
            Ok(None) => {
                std::thread::sleep(nap);
                nap = (nap * 2).min(Duration::from_millis(25));
            }
            Err(_) => break None,
        }
    };
    let Some(status) = status else {
        kill_group(pid);
        // Reap in the background: a process frozen at launch only dies once the
        // launch lets go of it, and the caller must not wait for that.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        return Err(ProcError::TimedOut {
            stdout: out.take(),
            stderr: err.take(),
        });
    };
    Ok(Output {
        status,
        stdout: out.take(),
        stderr: err.take(),
    })
}

#[cfg(not(unix))]
type Buf = Arc<Mutex<Vec<u8>>>;

#[cfg(not(unix))]
fn drain<R: Read + Send + 'static>(mut r: R) -> (Buf, std::thread::JoinHandle<()>) {
    let buf: Buf = Arc::default();
    let b = buf.clone();
    let h = std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = r.read(&mut chunk) {
            if n == 0 {
                break;
            }
            b.lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(&chunk[..n]);
        }
    });
    (buf, h)
}

#[cfg(not(unix))]
fn take(b: &Buf) -> Vec<u8> {
    std::mem::take(&mut *b.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Run `cmd` to its end or `limit`, whichever comes first. Stdin is closed.
#[cfg(not(unix))]
pub fn output(cmd: &mut Command, limit: Duration) -> Result<Output, ProcError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = mason_platform::process::spawn_group(cmd).map_err(ProcError::Spawn)?;
    let pid = child.id();
    let (out, h1) = drain(child.stdout.take().expect("piped"));
    let (err, h2) = drain(child.stderr.take().expect("piped"));
    let end = Instant::now() + limit;
    let mut nap = Duration::from_millis(1);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if Instant::now() >= end => break None,
            Ok(None) => {
                std::thread::sleep(nap);
                nap = (nap * 2).min(Duration::from_millis(25));
            }
            Err(_) => break None,
        }
    };
    let Some(status) = status else {
        kill_group(pid);
        // Reap in the background: a process frozen at launch only dies once the
        // launch lets go of it, and the caller must not wait for that.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        return Err(ProcError::TimedOut {
            stdout: take(&out),
            stderr: take(&err),
        });
    };
    // The pipes close when the process and its helpers are gone; a helper that
    // outlives it must not hold us up for ever.
    let settle = Instant::now() + Duration::from_secs(2);
    while !(h1.is_finished() && h2.is_finished()) && Instant::now() < settle {
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(Output {
        status,
        stdout: take(&out),
        stderr: take(&err),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn captures_output_while_a_helper_still_holds_the_streams_open() {
        use mason_platform::process::{exists, signal_process, Signal};

        let o = output(
            Command::new("sh").args(["-c", "sleep 60 & echo $!; echo error >&2"]),
            Duration::from_secs(10),
        )
        .unwrap();
        let pid = std::str::from_utf8(&o.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let helper_was_alive = exists(pid);
        let _ = signal_process(pid, Signal::Kill);
        assert!(helper_was_alive, "output waited for the helper to exit");
        assert!(o.status.success());
        assert_eq!(o.stderr, b"error\n");
    }

    #[test]
    fn runs_and_times_out() {
        let o = output(
            Command::new("sh").args(["-c", "echo hi; echo no >&2"]),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), "hi\n");
        assert_eq!(String::from_utf8_lossy(&o.stderr), "no\n");
        let t = Instant::now();
        let e = output(
            Command::new("sh").args(["-c", "echo started; sleep 30 & sleep 30"]),
            Duration::from_millis(300),
        );
        assert!(t.elapsed() < Duration::from_secs(3));
        match e {
            Err(ProcError::TimedOut { stdout, .. }) => assert_eq!(stdout, b"started\n"),
            other => panic!("{other:?}"),
        }
    }
}
