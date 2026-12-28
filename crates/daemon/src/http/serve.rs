// SPDX-License-Identifier: GPL-3.0-or-later

use super::router;
use crate::daemon::{now_ms, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;

/// The single-daemon lock, held for the life of the process. The file is
/// opened close-on-exec, so an `exec` (the managed loader, `take_over`) hands
/// it back; the new image takes it again and `ensure_single` retries briefly.
static SINGLE_LOCK: std::sync::Mutex<Option<std::fs::File>> = std::sync::Mutex::new(None);

/// Refuse to run if another daemon is already running on this data directory:
/// a kernel `flock` on `daemon.lock`, which a dead daemon can never leave held.
/// Call this *before* opening the store or resuming any work. A repeat call by
/// the holder does nothing.
pub fn ensure_single(cfg: &crate::config::DaemonConfig) -> std::io::Result<()> {
    use std::io::{Read, Seek, Write};
    let mut held = SINGLE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if held.is_some() {
        return Ok(());
    }
    std::fs::create_dir_all(&cfg.data_dir)?;
    let path = cfg.data_dir.join("daemon.lock");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        match f.try_lock() {
            Ok(()) => {
                let _ = f.set_len(0);
                let _ = f.rewind();
                let _ = write!(f, "{}", std::process::id());
                *held = Some(f);
                return Ok(());
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                if std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    continue;
                }
                let mut text = String::new();
                let _ = f.read_to_string(&mut text);
                let pid = text.trim().parse::<u32>().ok().or_else(|| {
                    std::fs::read_to_string(cfg.info_path())
                        .ok()
                        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                        .and_then(|v| v["pid"].as_u64())
                        .map(|p| p as u32)
                });
                let who = pid.map(|p| format!(" (pid {p})")).unwrap_or_default();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("a daemon is already running here{who}"),
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// Who holds a loopback port, as `pid N (command)`, if `lsof` can say.
fn port_holder(port: u16) -> Option<String> {
    let out = std::process::Command::new("lsof")
        .args(["-nP", "-t", &format!("-iTCP:{port}"), "-sTCP:LISTEN"])
        .output()
        .ok()?;
    let pid = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .to_string();
    let comm = std::process::Command::new("ps")
        .args(["-o", "comm=", "-p", &pid])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|c| !c.is_empty());
    Some(match comm {
        Some(c) => format!("pid {pid} ({c})"),
        None => format!("pid {pid}"),
    })
}

/// The message when the port is held by something else: who, and how to change it.
pub fn port_taken_message(port: u16, config_dir: &std::path::Path) -> String {
    let owner = port_holder(port).unwrap_or_else(|| "another process".into());
    format!(
        "port {port} on 127.0.0.1 is taken by {owner}; masond does not pick another port. \
         Stop that process, or choose a different port with --port N or with `[daemon] port = N` in {}",
        config_dir.join("daemon.toml").display()
    )
}

/// Bind loopback, announce ourselves in `daemon.json`, run the watchdog, serve.
pub async fn serve(d: Arc<Daemon>) -> std::io::Result<()> {
    serve_until(d, std::future::pending()).await
}

/// `serve`, stopping gracefully when `shutdown` completes: no new connections, and
/// it returns once the open ones are done (the caller bounds the wait).
pub async fn serve_until(
    d: Arc<Daemon>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    ensure_single(&d.cfg)?;
    let info = d.cfg.info_path();
    let secret = crate::loopback::load_or_create(&d.cfg.data_dir)?;
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", d.cfg.port)).await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            return Err(std::io::Error::new(
                e.kind(),
                port_taken_message(d.cfg.port, &d.cfg.config_dir),
            ))
        }
        Err(e) => return Err(e),
    };
    let port = listener.local_addr()?.port();
    let lan_port = if d.cfg.lan.enabled {
        Some(crate::lan::start(d.clone()).await?)
    } else {
        None
    };
    let node_port = if d.cfg.node.serve {
        Some(crate::node_serve::start(d.clone()).await?)
    } else {
        None
    };
    crate::nodes::start(&d);
    let tmp = info.with_extension("tmp");
    let mut announce = json!({"pid": std::process::id(), "port": port, "started_ms": now_ms()});
    if let (Some(p), Some(i)) = (node_port, d.node.info()) {
        announce["node_port"] = json!(p);
        announce["node_fingerprint"] = json!(i.fingerprint);
    }
    if let (Some(p), Some(i)) = (lan_port, d.lan.info()) {
        announce["lan_port"] = json!(p);
        announce["lan_fingerprint"] = json!(i.fingerprint);
    }
    std::fs::write(&tmp, announce.to_string())?;
    std::fs::rename(&tmp, &info)?;
    // Not labelled: it records the stalls, and must not name itself.
    tokio::spawn(crate::watchdog::run(d.clone()));
    tracing::info!(port, "masond listening on loopback");
    let again = d.clone();
    let lifecycle = d.shutdown.clone();
    let guard = Arc::new(crate::loopback::Guard {
        secret: (!d.demo).then_some(secret),
        port,
        path: crate::loopback::secret_path(&d.cfg.data_dir),
        daemon: d.clone(),
    });
    let app = router(d.clone())
        .layer(axum::middleware::from_fn_with_state(
            guard,
            crate::loopback::guard,
        ))
        .layer(axum::middleware::from_fn_with_state(
            d.clone(),
            crate::loop_label::label_request,
        ));
    let server = axum::serve(listener, app).with_graceful_shutdown(async move {
        tokio::select! {
            _ = shutdown => {}
            _ = lifecycle.notified() => {}
        }
        again.shut_down();
    });
    crate::loop_label::labelled(
        d,
        "http-accept",
        std::future::IntoFuture::into_future(server),
    )
    .await
}
