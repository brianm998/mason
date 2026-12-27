// SPDX-License-Identifier: GPL-3.0-or-later

//! #2371: the loopback port needs the owner secret, a loopback `Host` and no browser `Origin`,
//! checked over real TCP against a daemon served by `serve` on port 0.

use crate::support::*;
use mason_daemon::config::DaemonConfig;
use mason_daemon::Daemon;
use mason_protocol::client::Client;
use mason_protocol::*;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

struct Served {
    d: Arc<Daemon>,
    port: u16,
    secret: String,
    _dir: DaemonDir,
}

fn served() -> Served {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = DaemonConfig::new(
        dir.path().join("d"),
        dir.path().join("c"),
        bin("mason-step-host", "step-host"),
        bin("mason-adapters", "mason-mcp"),
    );
    cfg.port = 0;
    std::fs::create_dir_all(&cfg.data_dir).unwrap();
    mason_landing::git::keep_global_config();
    let d = Daemon::start(cfg).unwrap();
    let dir = DaemonDir::new(&d, dir);
    let d2 = d.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _ = rt.block_on(mason_daemon::http::serve(d2));
    });
    let info = d.cfg.info_path();
    let mut port = 0;
    wait_for("the socket to be served", 20, || {
        std::fs::read_to_string(&info)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| v["port"].as_u64())
            .map(|p| port = p as u16)
            .is_some()
    });
    let secret = std::fs::read_to_string(mason_daemon::loopback::secret_path(&d.cfg.data_dir))
        .unwrap()
        .trim()
        .to_string();
    Served {
        d,
        port,
        secret,
        _dir: dir,
    }
}

/// One request, raw: the status code and the body.
fn request(port: u16, method: &str, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: 0\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut text = String::new();
    s.read_to_string(&mut text).unwrap();
    let status = text
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (
        status,
        text.split("\r\n\r\n").nth(1).unwrap_or("").to_string(),
    )
}

fn upgrade(extra: &[(&str, &str)], host: &str) -> Vec<(String, String)> {
    let mut h: Vec<(String, String)> = vec![
        ("Host".into(), host.into()),
        ("Upgrade".into(), "websocket".into()),
        ("Connection".into(), "Upgrade".into()),
        ("Sec-WebSocket-Version".into(), "13".into()),
        (
            "Sec-WebSocket-Key".into(),
            "dGhlIHNhbXBsZSBub25jZQ==".into(),
        ),
    ];
    h.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    h
}

fn upgrade_status(port: u16, extra: &[(&str, &str)], host: &str) -> u16 {
    use std::io::BufRead;
    let mut req = String::from("GET /ws HTTP/1.1\r\n");
    for (k, v) in upgrade(extra, host) {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.write_all(req.as_bytes()).unwrap();
    // The first line only: a completed upgrade keeps the connection open.
    let mut line = String::new();
    std::io::BufReader::new(s).read_line(&mut line).unwrap();
    line.split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

#[test]
fn status_needs_the_secret() {
    let s = served();
    let host = format!("127.0.0.1:{}", s.port);
    let (code, body) = request(s.port, "GET", "/status", &[("Host", &host)]);
    assert_eq!(code, 401);
    assert!(
        body.contains("owner.secret") && !body.contains(&s.secret),
        "{body}"
    );
    let (code, _) = request(
        s.port,
        "GET",
        "/status",
        &[("Host", &host), ("x-mason-secret", &s.secret)],
    );
    assert_eq!(code, 200);
    let (code, _) = request(
        s.port,
        "GET",
        "/status",
        &[("Host", &host), ("x-mason-secret", "wrong")],
    );
    assert_eq!(code, 401);
}

#[test]
fn the_socket_refuses_a_browser_origin_and_a_missing_secret_and_serves_the_right_client() {
    let s = served();
    let host = format!("127.0.0.1:{}", s.port);
    let with = [("x-mason-secret", s.secret.as_str())];
    let origin = [
        ("x-mason-secret", s.secret.as_str()),
        ("Origin", "http://example.com"),
    ];
    assert_eq!(upgrade_status(s.port, &origin, &host), 403);
    assert_eq!(upgrade_status(s.port, &[], &host), 401);
    assert_eq!(upgrade_status(s.port, &with, &host), 101);

    let mut c = Client::connect_with(s.port, Encoding::Json, &s.secret).unwrap();
    c.hello(0, true).unwrap();
    let cmd = Command {
        id: String::new(),
        body: Some(command::Body::Raw(Raw {
            method: "GET".into(),
            path: "/status".into(),
            json: String::new(),
        })),
        actor: String::new(),
        reason: String::new(),
    };
    let (r, _) = c.command(cmd, Duration::from_secs(10)).unwrap();
    assert!(r.ok, "{r:?}");
    // The client without the secret is refused at the upgrade.
    assert!(Client::connect(s.port, Encoding::Json).is_err());
}

#[test]
fn a_foreign_host_is_refused_even_with_the_secret() {
    let s = served();
    let evil = format!("evil.example:{}", s.port);
    let (code, _) = request(
        s.port,
        "GET",
        "/status",
        &[("Host", &evil), ("x-mason-secret", &s.secret)],
    );
    assert!(code == 421 || code == 403, "{code}");
    let other = format!("127.0.0.1:{}", s.port.wrapping_add(1));
    let (code, _) = request(
        s.port,
        "GET",
        "/status",
        &[("Host", &other), ("x-mason-secret", &s.secret)],
    );
    assert!(code == 421 || code == 403, "{code}");
}

#[test]
fn the_secret_file_is_private_and_leaks_nowhere() {
    let s = served();
    let path = mason_daemon::loopback::secret_path(&s.d.cfg.data_dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    assert_eq!(s.secret.len(), 64);
    for entry in std::fs::read_dir(&s.d.cfg.data_dir).unwrap().flatten() {
        let p = entry.path();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        let is_text = name == "daemon.json" || name.ends_with(".log");
        if p != path && is_text {
            let text = std::fs::read_to_string(&p).unwrap_or_default();
            assert!(!text.contains(&s.secret), "{name} holds the secret");
        }
    }
}

#[test]
fn a_blind_post_is_refused_before_its_handler_runs() {
    let s = served();
    // Without a Host, and with a good Host but no secret: neither reaches `update_now`,
    // which would answer 409 (nothing to take over).
    let (code, _) = request(s.port, "POST", "/update/now", &[]);
    assert!(code == 421 || code == 403, "{code}");
    let host = format!("127.0.0.1:{}", s.port);
    let (code, _) = request(s.port, "POST", "/update/now", &[("Host", &host)]);
    assert_eq!(code, 401);
    // From a page: an Origin, even with the secret.
    let (code, _) = request(
        s.port,
        "POST",
        "/update/now",
        &[
            ("Host", &host),
            ("Origin", "https://evil.example"),
            ("x-mason-secret", &s.secret),
        ],
    );
    assert_eq!(code, 403);
}
