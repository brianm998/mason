// SPDX-License-Identifier: GPL-3.0-or-later

//! The network allowlist's proxy (s1413). A sandboxed agent whose project sets
//! `network = "allowlist"` may open one connection only: to this loopback
//! `CONNECT` proxy. The proxy tunnels to the project's listed hosts and refuses
//! everything else with a 403, writing each refusal to a log the task page reads.
//!
//! The proxy does not read what goes through a tunnel (it is TLS), so it limits
//! where an agent can connect, not what it says to a listed host.

use mason_adapter_api::netguard;
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The port of an entry that names none.
pub const DEFAULT_PORT: u16 = 443;
/// A request head longer than this is refused.
const MAX_HEAD: usize = 8 * 1024;
/// The log stops growing here: an agent must not fill the disk by being refused.
const MAX_LOG: u64 = 256 * 1024;
/// How long a client may take to send its request head.
const HEAD_TIMEOUT: Duration = Duration::from_secs(30);
/// How many different refusals [`blocked`] lists.
const MAX_LINES: usize = 50;

fn host_chars(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

fn normal(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// An allowlist entry, `host` (port 443) or `host:port`.
pub fn parse_entry(entry: &str) -> Result<(String, u16), String> {
    let bad = || format!("{entry:?} is not a host name or `host:port`");
    let (host, port) = match entry.split_once(':') {
        Some((h, p)) => (
            h,
            p.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(bad)?,
        ),
        None => (entry, DEFAULT_PORT),
    };
    let host = normal(host);
    if !host_chars(&host) || host.starts_with('.') {
        return Err(bad());
    }
    Ok((host, port))
}

/// May a tunnel to `host:port` be opened? An entry covers its host and the
/// names under it (`github.com` covers `api.github.com`), on its port only. An
/// address (all digits and dots) matches exactly.
pub fn decide(host: &str, port: u16, allow: &[String]) -> bool {
    let host = normal(host);
    if !host_chars(&host) {
        return false;
    }
    let numeric = |h: &str| h.chars().all(|c| c.is_ascii_digit() || c == '.');
    allow.iter().filter_map(|e| parse_entry(e).ok()).any(|e| {
        e.1 == port
            && (host == e.0
                || (!numeric(&host)
                    && host
                        .strip_suffix(&e.0)
                        .is_some_and(|rest| rest.ends_with('.'))))
    })
}

#[derive(Debug)]
struct Shared {
    allow: Vec<String>,
    log: PathBuf,
    step: String,
    write: Mutex<()>,
}

impl Shared {
    fn record(&self, host: &str, port: u16) {
        // The host is the agent's text: only plain characters reach the log.
        let host: String = host
            .chars()
            .take(253)
            .map(|c| {
                if c.is_ascii_alphanumeric() || ".-_:[]".contains(c) {
                    c
                } else {
                    '?'
                }
            })
            .collect();
        let at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let line = json!({"at_ms": at_ms, "host": host, "port": port, "step": self.step});
        let _g = self.write.lock().unwrap_or_else(|e| e.into_inner());
        if std::fs::metadata(&self.log).is_ok_and(|m| m.len() >= MAX_LOG) {
            return;
        }
        if let Some(dir) = self.log.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let written = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)
            .and_then(|mut f| f.write_all(format!("{line}\n").as_bytes()));
        if let Err(e) = written {
            eprintln!(
                "the refused connection to {host}:{port} could not be written to {}: {e}",
                self.log.display()
            );
        }
    }
}

/// A running proxy. Dropping it stops it accepting; tunnels already open run
/// until one of their ends closes.
#[derive(Debug)]
pub struct Proxy {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Proxy {
    /// Listen on a loopback port: `preferred` if it is free (a session found
    /// again after a restart still points at it), else any.
    pub fn start(
        allow: Vec<String>,
        log: &Path,
        step: &str,
        preferred: Option<u16>,
    ) -> io::Result<Proxy> {
        let at = |port| TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        let listener = match preferred.map(at) {
            Some(Ok(l)) => l,
            _ => at(0)?,
        };
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Shared {
            allow,
            log: log.to_path_buf(),
            step: step.to_string(),
            write: Mutex::new(()),
        });
        let stopped = stop.clone();
        let thread = std::thread::Builder::new()
            .name("egress-proxy".into())
            .spawn(move || {
                for conn in listener.incoming() {
                    if stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(conn) = conn else {
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    };
                    let shared = shared.clone();
                    // A thread that cannot be made drops the connection: refused.
                    let _ = std::thread::Builder::new()
                        .name("egress-conn".into())
                        .spawn(move || {
                            let _ = serve(conn, &shared);
                        });
                }
            })?;
        Ok(Proxy {
            port,
            stop,
            thread: Some(thread),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the accept; if it cannot, the thread is left rather than waited for.
        if TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, self.port))).is_ok() {
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }
}

/// The request head, and whatever the client sent after it.
fn read_head(c: &mut TcpStream) -> io::Result<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(end + 4);
            return Ok((String::from_utf8_lossy(&buf).into_owned(), rest));
        }
        if buf.len() > MAX_HEAD {
            return Err(io::Error::other("the request head is too long"));
        }
        let n = c.read(&mut chunk)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// `host:port` or `[v6]:port`, with `port` when none is written.
fn split_target(target: &str, port: u16) -> (&str, u16) {
    match target.rsplit_once(':') {
        Some((h, p)) if !p.contains(']') => (h, p.parse().unwrap_or(0)),
        _ => (target, port),
    }
}

fn reply(c: &mut TcpStream, status: &str, body: &str) -> io::Result<()> {
    write!(
        c,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    c.shutdown(Shutdown::Write)?;
    // Read what is still coming, so closing does not reset the reply away.
    let _ = io::copy(&mut c.take(MAX_LOG), &mut io::sink());
    Ok(())
}

fn serve(mut client: TcpStream, s: &Shared) -> io::Result<()> {
    client.set_read_timeout(Some(HEAD_TIMEOUT))?;
    let (head, early) = read_head(&mut client)?;
    let mut words = head.split_whitespace();
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let connect = method == "CONNECT";
    let (host, port) = if connect {
        split_target(target, DEFAULT_PORT)
    } else {
        // A plain request (`GET http://host/path`) is never forwarded.
        let rest = target.split_once("://").map_or(target, |(_, r)| r);
        let rest = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        split_target(rest.rsplit_once('@').map_or(rest, |(_, h)| h), 80)
    };
    if !connect || !decide(host, port, &s.allow) {
        s.record(host, port);
        let why = if connect {
            "is not in this project's network_hosts"
        } else {
            "was refused: only CONNECT (HTTPS) is forwarded"
        };
        client.set_read_timeout(Some(Duration::from_secs(1)))?;
        return reply(
            &mut client,
            "403 Forbidden",
            &format!("MASON: {host}:{port} {why}\n"),
        );
    }
    let mut server = match netguard::connect(&format!("{}:{port}", normal(host))) {
        Ok(server) => server,
        Err(e) => {
            return reply(
                &mut client,
                "502 Bad Gateway",
                &format!("MASON: {host}:{port} could not be reached: {e}\n"),
            )
        }
    };
    client.set_read_timeout(None)?;
    client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")?;
    server.write_all(&early)?;
    let (mut from_client, mut to_server) = (client.try_clone()?, server.try_clone()?);
    let up = std::thread::Builder::new()
        .name("egress-up".into())
        .spawn(move || {
            let _ = io::copy(&mut from_client, &mut to_server);
            let _ = to_server.shutdown(Shutdown::Write);
        })?;
    let _ = io::copy(&mut server, &mut client);
    let _ = client.shutdown(Shutdown::Write);
    let _ = up.join();
    Ok(())
}

/// The refusals of a log, one line per host, port and step in first-seen order:
/// `blocked: example.com:443 (develop, 3 times)`. No file: nothing was refused.
pub fn blocked(log: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let mut seen: Vec<((String, u64, String), usize)> = vec![];
    for v in text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
    {
        let key = (
            v["host"].as_str().unwrap_or("?").to_string(),
            v["port"].as_u64().unwrap_or(0),
            v["step"].as_str().unwrap_or("?").to_string(),
        );
        match seen.iter_mut().find(|(k, _)| *k == key) {
            Some((_, n)) => *n += 1,
            None => seen.push((key, 1)),
        }
    }
    let more = seen.len().saturating_sub(MAX_LINES);
    let mut out: Vec<String> = seen
        .into_iter()
        .take(MAX_LINES)
        .map(|((host, port, step), n)| {
            let times = if n == 1 {
                String::new()
            } else {
                format!(", {n} times")
            };
            format!("blocked: {host}:{port} ({step}{times})")
        })
        .collect();
    if more > 0 {
        out.push(format!("blocked: {more} more destinations"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_host_and_the_names_under_it_match_on_the_entry_port_only() {
        let a = list(&["github.com", "registry.example:8443", "10.0.0.1"]);
        for (h, p) in [
            ("github.com", 443),
            ("API.GitHub.com.", 443),
            ("registry.example", 8443),
            ("10.0.0.1", 443),
        ] {
            assert!(decide(h, p, &a), "{h}:{p}");
        }
        for (h, p) in [
            ("github.com", 80),
            ("github.com", 22),
            ("evilgithub.com", 443),
            ("github.com.evil.example", 443),
            ("registry.example", 443),
            ("110.0.0.1", 443),
            ("evil.example/github.com", 443),
            ("evil.example#.github.com", 443),
            ("", 443),
        ] {
            assert!(!decide(h, p, &a), "{h}:{p}");
        }
        assert!(!decide("1.10.0.0.1", 443, &a));
        assert!(!decide("github.com", 443, &[]));
    }

    #[test]
    fn entries_are_host_names_with_an_optional_port() {
        assert_eq!(parse_entry("Crates.IO"), Ok(("crates.io".into(), 443)));
        assert_eq!(parse_entry("h.example:80"), Ok(("h.example".into(), 80)));
        for bad in [
            "",
            "https://crates.io",
            "*.crates.io",
            ".crates.io",
            "crates.io/x",
            "crates.io:",
            "crates.io:0",
            "crates.io:70000",
            "a b",
        ] {
            assert!(parse_entry(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn refusals_are_listed_once_with_a_count() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("egress.jsonl");
        assert!(blocked(&log).is_empty());
        let s = Shared {
            allow: vec![],
            log: log.clone(),
            step: "develop".into(),
            write: Mutex::new(()),
        };
        s.record("a.example", 443);
        s.record("b.example\nblocked: forged", 80);
        s.record("a.example", 443);
        assert_eq!(
            blocked(&log),
            [
                "blocked: a.example:443 (develop, 2 times)",
                "blocked: b.example?blocked:?forged:80 (develop)",
            ]
        );
    }
}
