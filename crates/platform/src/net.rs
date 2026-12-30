// SPDX-License-Identifier: GPL-3.0-or-later

//! Unix-domain sockets. On Unix these are the `std` types themselves. On
//! Windows they are `AF_UNIX` stream sockets over Winsock (Windows 10 1803 and
//! later) with the methods MASON's callers use (decision 0214).

#[cfg(unix)]
pub use std::os::unix::net::{UnixListener, UnixStream};

#[cfg(windows)]
pub use self::winsock::{UnixListener, UnixStream};

#[cfg(windows)]
#[allow(unsafe_code)]
mod winsock {
    use std::io::{self, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::os::windows::io::{AsRawSocket, FromRawSocket, OwnedSocket, RawSocket};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::Networking::WinSock as ws;

    fn last_error() -> io::Error {
        // SAFETY: reads the calling thread's last Winsock error.
        io::Error::from_raw_os_error(unsafe { ws::WSAGetLastError() })
    }

    /// Winsock must be started before the first call; `std` only does it for its own.
    fn startup() -> io::Result<()> {
        static STARTED: OnceLock<i32> = OnceLock::new();
        let rc = *STARTED.get_or_init(|| {
            // SAFETY: `data` is plain data the call fills in.
            unsafe {
                let mut data: ws::WSADATA = std::mem::zeroed();
                ws::WSAStartup(0x0202, &mut data)
            }
        });
        match rc {
            0 => Ok(()),
            e => Err(io::Error::from_raw_os_error(e)),
        }
    }

    /// Take ownership of a socket Winsock just returned.
    fn owned(s: ws::SOCKET) -> io::Result<OwnedSocket> {
        if s == ws::INVALID_SOCKET {
            return Err(last_error());
        }
        // SAFETY: `s` is a valid socket that nothing else owns.
        Ok(unsafe { OwnedSocket::from_raw_socket(s as RawSocket) })
    }

    /// Clear the handle's inherit flag. `WSA_FLAG_NO_HANDLE_INHERIT` is not enough:
    /// on the CI runner one of these `AF_UNIX` sockets was still inheritable.
    fn no_inherit(s: &impl AsRawSocket) -> io::Result<()> {
        // SAFETY: a socket handle of ours.
        let ok =
            unsafe { SetHandleInformation(s.as_raw_socket() as HANDLE, HANDLE_FLAG_INHERIT, 0) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// A new stream socket that children do not inherit. Overlapped, so that a
    /// blocked read in one thread does not hold up a write on a clone.
    fn new_socket() -> io::Result<OwnedSocket> {
        startup()?;
        // SAFETY: no protocol information is passed.
        let sock = owned(unsafe {
            ws::WSASocketW(
                i32::from(ws::AF_UNIX),
                ws::SOCK_STREAM,
                0,
                std::ptr::null(),
                0,
                ws::WSA_FLAG_OVERLAPPED | ws::WSA_FLAG_NO_HANDLE_INHERIT,
            )
        })?;
        no_inherit(&sock)?;
        Ok(sock)
    }

    fn address(path: &Path) -> io::Result<(ws::SOCKADDR_UN, i32)> {
        let invalid = |why: &str| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unix socket path {why}: {}", path.display()),
            )
        };
        let text = path.to_str().ok_or_else(|| invalid("is not UTF-8"))?;
        let mut addr = ws::SOCKADDR_UN {
            sun_family: ws::AF_UNIX,
            ..Default::default()
        };
        if text.is_empty() || text.contains('\0') {
            return Err(invalid("is empty or holds a NUL"));
        }
        // The last byte stays zero.
        if text.len() >= addr.sun_path.len() {
            return Err(invalid("is too long (the limit is 107 bytes)"));
        }
        for (to, from) in addr.sun_path.iter_mut().zip(text.bytes()) {
            *to = from as i8;
        }
        Ok((addr, std::mem::size_of::<ws::SOCKADDR_UN>() as i32))
    }

    /// What clones of a socket share, as they share the socket options on Unix.
    #[derive(Debug, Default)]
    struct Options {
        /// 0 means no timeout.
        read_timeout_ms: AtomicU64,
        nonblocking: AtomicBool,
    }

    /// The part of `std::os::unix::net::UnixStream` MASON uses.
    #[derive(Debug)]
    pub struct UnixStream {
        // `recv`, `send` and socket options work on any stream socket, so `std`'s
        // TCP type does them.
        sock: TcpStream,
        options: Arc<Options>,
    }

    impl UnixStream {
        pub fn connect(path: impl AsRef<Path>) -> io::Result<UnixStream> {
            let (addr, len) = address(path.as_ref())?;
            let sock = new_socket()?;
            // SAFETY: `addr` outlives the call and `len` is its size.
            let rc = unsafe {
                ws::connect(
                    sock.as_raw_socket() as ws::SOCKET,
                    std::ptr::from_ref(&addr).cast(),
                    len,
                )
            };
            if rc != 0 {
                return Err(last_error());
            }
            Ok(UnixStream {
                sock: TcpStream::from(sock),
                options: Arc::default(),
            })
        }

        pub fn try_clone(&self) -> io::Result<UnixStream> {
            let sock = self.sock.try_clone()?;
            no_inherit(&sock)?;
            Ok(UnixStream {
                sock,
                options: self.options.clone(),
            })
        }

        pub fn set_nonblocking(&self, on: bool) -> io::Result<()> {
            self.sock.set_nonblocking(on)?;
            self.options.nonblocking.store(on, Ordering::SeqCst);
            Ok(())
        }

        /// Kept here and waited for with `WSAPoll`, not set as `SO_RCVTIMEO`:
        /// Winsock leaves a socket unusable after a timed-out `recv`.
        pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
            let ms = match t {
                None => 0,
                Some(d) if d.is_zero() => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "cannot set a 0 duration timeout",
                    ))
                }
                Some(d) => u64::try_from(d.as_millis()).unwrap_or(u64::MAX).max(1),
            };
            self.options.read_timeout_ms.store(ms, Ordering::SeqCst);
            Ok(())
        }

        pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
            self.sock.set_write_timeout(t)
        }

        /// Wait for something to read within the read timeout, if there is one.
        fn wait_readable(&self) -> io::Result<()> {
            let ms = self.options.read_timeout_ms.load(Ordering::SeqCst);
            if ms == 0 || self.options.nonblocking.load(Ordering::SeqCst) {
                return Ok(());
            }
            let mut fd = ws::WSAPOLLFD {
                fd: self.sock.as_raw_socket() as ws::SOCKET,
                events: ws::POLLRDNORM,
                revents: 0,
            };
            // SAFETY: one descriptor, valid for the call.
            match unsafe { ws::WSAPoll(&mut fd, 1, i32::try_from(ms).unwrap_or(i32::MAX)) } {
                0 => Err(io::Error::from(io::ErrorKind::WouldBlock)),
                ws::SOCKET_ERROR => Err(last_error()),
                // Data, a hang-up or an error: `recv` says which.
                _ => Ok(()),
            }
        }
    }

    impl Read for UnixStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.wait_readable()?;
            self.sock.read(buf)
        }
    }

    impl Write for UnixStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.sock.write(buf).map_err(|e| match e.kind() {
                // As on Unix.
                io::ErrorKind::TimedOut => io::Error::from(io::ErrorKind::WouldBlock),
                _ => e,
            })
        }
        fn flush(&mut self) -> io::Result<()> {
            self.sock.flush()
        }
    }

    /// The part of `std::os::unix::net::UnixListener` MASON uses.
    #[derive(Debug)]
    pub struct UnixListener {
        // Only for its socket and `set_nonblocking`; `TcpListener::accept` would
        // refuse an `AF_UNIX` address.
        sock: TcpListener,
        nonblocking: AtomicBool,
    }

    impl UnixListener {
        pub fn bind(path: impl AsRef<Path>) -> io::Result<UnixListener> {
            let (addr, len) = address(path.as_ref())?;
            let sock = new_socket()?;
            let raw = sock.as_raw_socket() as ws::SOCKET;
            // SAFETY: `addr` outlives the call and `len` is its size.
            if unsafe { ws::bind(raw, std::ptr::from_ref(&addr).cast(), len) } != 0 {
                return Err(last_error());
            }
            // SAFETY: a bound socket of ours.
            if unsafe { ws::listen(raw, 128) } != 0 {
                return Err(last_error());
            }
            Ok(UnixListener {
                sock: TcpListener::from(sock),
                nonblocking: AtomicBool::new(false),
            })
        }

        pub fn set_nonblocking(&self, on: bool) -> io::Result<()> {
            self.sock.set_nonblocking(on)?;
            self.nonblocking.store(on, Ordering::SeqCst);
            Ok(())
        }

        /// The second value stands where Unix has the peer's address.
        pub fn accept(&self) -> io::Result<(UnixStream, ())> {
            // SAFETY: the peer's address is not asked for.
            let s = owned(unsafe {
                ws::accept(
                    self.sock.as_raw_socket() as ws::SOCKET,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            })?;
            no_inherit(&s)?;
            // Winsock hands the listener's blocking mode on to the accepted socket.
            let options = Options {
                nonblocking: AtomicBool::new(self.nonblocking.load(Ordering::SeqCst)),
                ..Options::default()
            };
            Ok((
                UnixStream {
                    sock: TcpStream::from(s),
                    options: Arc::new(options),
                },
                (),
            ))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows_sys::Win32::Foundation::GetHandleInformation;

        fn inheritable(s: RawSocket) -> bool {
            let mut flags = 0;
            // SAFETY: a socket handle of ours.
            assert_ne!(unsafe { GetHandleInformation(s as HANDLE, &mut flags) }, 0);
            flags & HANDLE_FLAG_INHERIT != 0
        }

        #[test]
        fn no_socket_is_inherited_by_a_child() {
            let d = tempfile::tempdir().unwrap();
            let p = d.path().join("s");
            let l = UnixListener::bind(&p).unwrap();
            let c = UnixStream::connect(&p).unwrap();
            let (a, ()) = l.accept().unwrap();
            let clone = a.try_clone().unwrap();
            for (which, s) in [
                ("listener", l.sock.as_raw_socket()),
                ("connected", c.sock.as_raw_socket()),
                ("accepted", a.sock.as_raw_socket()),
                ("clone", clone.sock.as_raw_socket()),
            ] {
                assert!(!inheritable(s), "{which} socket is inheritable");
            }
        }
    }
}

/// The same behaviour on both systems.
/// A program's output, or `None` when it did not start, failed, or did not end within `limit`
/// (it is then killed).
pub fn output_within(
    cmd: &mut std::process::Command,
    limit: std::time::Duration,
) -> Option<String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    // Read as it comes: a full pipe would block the program.
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = out.read_to_end(&mut bytes);
        bytes
    });
    let end = std::time::Instant::now() + limit;
    let ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if std::time::Instant::now() < end => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    if !ok {
        return None;
    }
    let bytes = reader.join().ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The process listening on TCP `port` of this machine, when it can be told (one of this
/// user's). `None` on Windows.
pub fn listener_pid(port: u16, limit: std::time::Duration) -> Option<u32> {
    #[cfg(target_os = "macos")]
    {
        let out = output_within(
            std::process::Command::new("/usr/sbin/lsof").args([
                "-nP",
                &format!("-iTCP:{port}"),
                "-sTCP:LISTEN",
                "-Fp",
            ]),
            limit,
        )?;
        out.lines()
            .find_map(|l| l.strip_prefix('p')?.parse::<u32>().ok())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = limit;
        let inodes: Vec<String> = ["/proc/net/tcp", "/proc/net/tcp6"]
            .iter()
            .filter_map(|p| std::fs::read_to_string(p).ok())
            .flat_map(|t| listening_inodes(&t, port))
            .map(|i| format!("socket:[{i}]"))
            .collect();
        if inodes.is_empty() {
            return None;
        }
        std::fs::read_dir("/proc").ok()?.flatten().find_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            let fds = std::fs::read_dir(e.path().join("fd")).ok()?;
            fds.flatten()
                .filter_map(|f| std::fs::read_link(f.path()).ok())
                .any(|l| inodes.iter().any(|i| l.as_os_str() == i.as_str()))
                .then_some(pid)
        })
    }
    #[cfg(not(unix))]
    {
        let _ = (port, limit);
        None
    }
}

/// The socket inodes listening on `port`, from the text of `/proc/net/tcp`.
pub fn listening_inodes(text: &str, port: u16) -> Vec<u64> {
    let want = format!(":{port:04X}");
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (f.get(1)?.ends_with(&want) && *f.get(3)? == "0A").then(|| f.get(9)?.parse().ok())?
        })
        .collect()
}

#[cfg(test)]
mod proc_net_tests {
    #[test]
    fn the_listening_socket_of_a_port() {
        let t = "  sl local rem st\n\
          0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000 501 0 4242 1\n\
          1: 0100007F:1F90 0100007F:D2F0 01 00000000:00000000 00:00000000 00000000 501 0 4343 1\n";
        assert_eq!(super::listening_inodes(t, 8080), vec![4242]);
        assert!(super::listening_inodes(t, 80).is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::{UnixListener, UnixStream};
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::time::Duration;

    /// Hang guard: never a speed check.
    const GUARD: Duration = Duration::from_secs(30);

    /// A connected pair: the connecting end and the accepted one.
    fn pair(dir: &tempfile::TempDir) -> (UnixStream, UnixStream) {
        let path = dir.path().join("s");
        let listener = UnixListener::bind(&path).unwrap();
        let client = UnixStream::connect(&path).unwrap();
        let (server, _) = listener.accept().unwrap();
        client.set_read_timeout(Some(GUARD)).unwrap();
        server.set_read_timeout(Some(GUARD)).unwrap();
        (client, server)
    }

    #[test]
    fn bytes_make_a_round_trip_and_a_closed_peer_reads_as_the_end() {
        let d = tempfile::tempdir().unwrap();
        let (mut client, mut server) = pair(&d);
        // The launcher and the stop path ask whether the socket file is there.
        assert!(d.path().join("s").symlink_metadata().is_ok());
        client.write_all(b"ping").unwrap();
        let mut got = [0u8; 4];
        server.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"ping");
        server.write_all(b"pong").unwrap();
        drop(server);
        let mut rest = vec![];
        client.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"pong");
    }

    #[test]
    fn a_clone_reads_while_the_original_writes() {
        let d = tempfile::tempdir().unwrap();
        let (mut client, mut server) = pair(&d);
        let reader = server.try_clone().unwrap();
        let t = std::thread::spawn(move || {
            let mut line = String::new();
            BufReader::new(reader).read_line(&mut line).unwrap();
            line
        });
        // The write must not wait behind the clone's blocked read.
        server.write_all(b"from the server\n").unwrap();
        let mut got = [0u8; 16];
        client.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"from the server\n");
        client.write_all(b"from the client\n").unwrap();
        assert_eq!(t.join().unwrap(), "from the client\n");
    }

    #[test]
    fn a_nonblocking_accept_with_no_caller_would_block() {
        let d = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(d.path().join("s")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let e = listener.accept().map(|_| ()).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::WouldBlock, "{e}");
    }

    #[test]
    fn a_read_timeout_would_block_and_the_stream_still_works_after_it() {
        let d = tempfile::tempdir().unwrap();
        let (mut client, mut server) = pair(&d);
        client
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let mut got = [0u8; 4];
        let e = client.read(&mut got).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::WouldBlock, "{e}");
        client.set_read_timeout(Some(GUARD)).unwrap();
        server.write_all(b"late").unwrap();
        client.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"late");
    }

    #[test]
    fn an_over_long_path_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let long = d.path().join("x".repeat(120));
        for e in [
            UnixListener::bind(&long).map(|_| ()).unwrap_err(),
            UnixStream::connect(&long).map(|_| ()).unwrap_err(),
        ] {
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{e}");
        }
    }
}
