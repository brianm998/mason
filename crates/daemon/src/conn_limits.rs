// SPDX-License-Identifier: GPL-3.0-or-later

//! Limits on the connections the LAN and node listeners accept. Both listeners are open to the
//! network and take a TLS connection before they know who is on the other end, so a host could
//! open many connections and hold them. Each listener keeps a total cap and a cap per source,
//! closes a connection over either cap before the TLS handshake, and drops a client that is slow
//! to send its request headers or sends nothing at all.

use axum::Router;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Connections one listener serves at once. A phone's monitor (an upgraded WebSocket) keeps its
/// place for as long as it is open; a few phones and nodes are far below this.
pub const MAX_CONNECTIONS: usize = 64;
/// Connections one source (an IPv4 address or an IPv6 /64) may hold at once: a client uses a
/// few, and no one host can then take more than an eighth of the listener.
pub const MAX_PER_SOURCE: u32 = 8;
/// How long a client has to send the head of a request, on a new connection and between
/// requests on a kept one.
pub const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a connection may go without sending its first request (hyper times only HTTP/1
/// heads; this covers an HTTP/2 client that sends nothing).
pub const FIRST_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the TLS handshake may take.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// The admission state of one listener.
#[derive(Clone)]
pub struct ConnLimits {
    permits: Arc<Semaphore>,
    per_source: Arc<Mutex<HashMap<String, u32>>>,
    max_per_source: u32,
}

/// A connection's place; dropping it gives the place back.
pub struct Admitted {
    _permit: OwnedSemaphorePermit,
    source: String,
    per_source: Arc<Mutex<HashMap<String, u32>>>,
}

impl Drop for Admitted {
    fn drop(&mut self) {
        if let Ok(mut m) = self.per_source.lock() {
            if let Some(n) = m.get_mut(&self.source) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    m.remove(&self.source);
                }
            }
        }
    }
}

impl Default for ConnLimits {
    fn default() -> Self {
        Self::new(MAX_CONNECTIONS, MAX_PER_SOURCE)
    }
}

impl ConnLimits {
    pub fn new(total: usize, per_source: u32) -> Self {
        ConnLimits {
            permits: Arc::new(Semaphore::new(total)),
            per_source: Default::default(),
            max_per_source: per_source,
        }
    }

    /// Admit a connection from `source`, or refuse it: the listener closes a refused one at once.
    pub fn admit(&self, source: &str) -> Option<Admitted> {
        let key = mason_core::access::source_key(source);
        let permit = self.permits.clone().try_acquire_owned().ok()?;
        let mut m = self.per_source.lock().ok()?;
        let n = m.entry(key.clone()).or_insert(0);
        if *n >= self.max_per_source {
            return None;
        }
        *n += 1;
        Some(Admitted {
            _permit: permit,
            source: key,
            per_source: self.per_source.clone(),
        })
    }
}

/// Serve `app` on one TLS connection with the header timeout, and drop the connection if no
/// request comes in `FIRST_REQUEST_TIMEOUT`.
pub async fn serve_conn<I>(io: I, app: Router)
where
    I: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
    use hyper_util::server::conn::auto::Builder;
    use hyper_util::service::TowerToHyperService;
    let seen = Arc::new(AtomicBool::new(false));
    let flag = seen.clone();
    let app = app.layer(axum::middleware::map_request(
        move |req: axum::extract::Request| {
            let flag = flag.clone();
            async move {
                flag.store(true, Ordering::SeqCst);
                req
            }
        },
    ));
    let mut builder = Builder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_READ_TIMEOUT);
    let conn =
        builder.serve_connection_with_upgrades(TokioIo::new(io), TowerToHyperService::new(app));
    tokio::pin!(conn);
    tokio::select! {
        _ = &mut conn => {}
        _ = tokio::time::sleep(FIRST_REQUEST_TIMEOUT) => {
            if seen.load(Ordering::SeqCst) {
                let _ = conn.await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_total_and_per_source_caps_refuse_and_give_places_back() {
        let l = ConnLimits::new(3, 2);
        let a1 = l.admit("10.0.0.1").unwrap();
        let _a2 = l.admit("10.0.0.1").unwrap();
        // The source is at its cap; another source is fine.
        assert!(l.admit("10.0.0.1").is_none());
        let _b = l.admit("10.0.0.2").unwrap();
        // The total is used up.
        assert!(l.admit("10.0.0.3").is_none());
        drop(a1);
        assert!(l.admit("10.0.0.3").is_some());
    }

    #[test]
    fn an_ipv6_64_shares_one_source_cap() {
        let l = ConnLimits::new(10, 2);
        let _a = l.admit("fe80::1").unwrap();
        let _b = l.admit("fe80::2").unwrap();
        assert!(l.admit("fe80::3").is_none());
        assert!(l.admit("fe80:0:0:1::1").is_some());
    }

    #[test]
    fn the_defaults_are_the_documented_ones() {
        let l = ConnLimits::default();
        let held: Vec<_> = (0..MAX_PER_SOURCE)
            .map(|_| l.admit("10.1.1.1").unwrap())
            .collect();
        assert!(l.admit("10.1.1.1").is_none());
        drop(held);
        assert!(l.admit("10.1.1.1").is_some());
    }
}
