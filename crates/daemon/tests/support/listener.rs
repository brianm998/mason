// SPDX-License-Identifier: GPL-3.0-or-later

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// A loopback fixture whose accept loop ends with its test, including on panic.
pub struct Listener {
    stop: Arc<AtomicBool>,
    addr: SocketAddr,
    thread: Option<JoinHandle<()>>,
}

impl Listener {
    pub fn start(serve: impl FnOnce(Connections) + Send + 'static) -> (SocketAddr, Self) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = thread::spawn(move || serve(Connections { listener, stopped }));
        (
            addr,
            Self {
                stop,
                addr,
                thread: Some(thread),
            },
        )
    }
}

impl Listener {
    /// Stop the accept loop and join it. `wake` is tried until the thread has ended: a connect
    /// can fail on a loaded Mac, and one that fails leaves `accept` blocked for ever. A `serve`
    /// still busy in a handler is waited for.
    pub fn end(&mut self, mut wake: impl FnMut(SocketAddr)) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            while !thread.is_finished() {
                wake(self.addr);
                thread::sleep(Duration::from_millis(10));
            }
            let _ = thread.join();
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // The connection wakes the blocked accept; the loop sees the flag and ends.
        self.end(|addr| {
            let _ = TcpStream::connect_timeout(&addr, Duration::from_secs(1));
        });
    }
}

pub struct Connections {
    listener: TcpListener,
    stopped: Arc<AtomicBool>,
}

impl Iterator for Connections {
    type Item = TcpStream;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.stopped.load(Ordering::Acquire) {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if self.stopped.load(Ordering::Acquire) {
                        return None;
                    }
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    stream
                        .set_write_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    return Some(stream);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => panic!("fixture listener failed: {e}"),
            }
        }
        None
    }
}
