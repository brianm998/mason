// SPDX-License-Identifier: GPL-3.0-or-later

//! A minimal HTTP/1.1 client for the daemon's loopback API: one request per
//! connection, JSON in and out. (Stage 11 moves the CLI onto the same
//! WebSocket protocol the monitors use.)

use serde_json::Value;
use std::path::Path;
use std::time::Duration;

pub struct Daemon {
    pub port: u16,
    /// The loopback owner secret (`owner.secret` beside `daemon.json`).
    secret: String,
    /// A step's run token (`MASON_RUN_TOKEN`). When it is set the CLI presents it and never reads
    /// `owner.secret`: an agent acts as the agent it is, not as the owner (#2378).
    token: String,
    data_dir: std::path::PathBuf,
}

pub enum CallError {
    /// No daemon is running (or its record is stale).
    NotRunning(String),
    Io(String),
    /// The daemon answered with an error.
    Api(u16, String),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::NotRunning(m) | CallError::Io(m) => write!(f, "{m}"),
            CallError::Api(code, m) => write!(f, "{m} (HTTP {code})"),
        }
    }
}

/// `why`, and the reason the daemon last refused to start, if that is why it is down.
fn down(data_dir: &Path, why: String) -> CallError {
    CallError::NotRunning(match mason_daemon::config_check::reason(data_dir) {
        Some(r) => format!("{why}\nIt last refused to start: {r}"),
        None => why,
    })
}

pub fn find(data_dir: &Path) -> Result<Daemon, CallError> {
    let info = data_dir.join("daemon.json");
    let text = std::fs::read_to_string(&info).map_err(|_| {
        down(
            data_dir,
            format!(
                "masond is not running (no {} yet). Start it with `masond`.",
                info.display()
            ),
        )
    })?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| CallError::Io(format!("{}: {e}", info.display())))?;
    let pid = v["pid"].as_u64().unwrap_or(0) as u32;
    if !mason_step_host::registry::pid_alive(pid) {
        return Err(down(
            data_dir,
            format!(
                "masond is not running (pid {pid} from {} is gone). Start it with `masond`.",
                info.display()
            ),
        ));
    }
    let token = std::env::var("MASON_RUN_TOKEN")
        .unwrap_or_default()
        .trim()
        .to_string();
    let port = v["port"].as_u64().unwrap_or(0) as u16;
    if !token.is_empty() {
        return Ok(Daemon {
            port,
            secret: String::new(),
            token,
            data_dir: data_dir.to_path_buf(),
        });
    }
    let secret_file = data_dir.join("owner.secret");
    let secret = std::fs::read_to_string(&secret_file)
        .map_err(|e| {
            CallError::Io(format!(
                "cannot read the owner secret {}: {e}. The running masond may be older than the \
                 secret: restart it.",
                secret_file.display()
            ))
        })?
        .trim()
        .to_string();
    Ok(Daemon {
        port,
        secret,
        token: String::new(),
        data_dir: data_dir.to_path_buf(),
    })
}

/// What this command line calls itself in its hello: `agent:<task>` inside a task's step
/// (`MASON_TASK` is in its environment), else `cli`.
fn client_name(task: Option<&str>) -> String {
    match task.filter(|t| !t.is_empty()) {
        Some(t) => format!("agent:{t}"),
        None => "cli".into(),
    }
}

impl Daemon {
    /// A client socket to this daemon, carrying the owner secret.
    pub fn connect(
        &self,
        enc: mason_protocol::Encoding,
    ) -> Result<mason_protocol::client::Client, String> {
        if self.token.is_empty() {
            mason_protocol::client::Client::connect_with(self.port, enc, &self.secret)
        } else {
            mason_protocol::client::Client::connect_with_token(self.port, enc, &self.token)
        }
    }

    /// One call, over the same WebSocket protocol the monitors use (Part 16):
    /// connect, say hello asking for no views, send the command, read its
    /// result. Everything a monitor can do goes through here.
    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, CallError> {
        use mason_protocol::{command, Command, Encoding, Raw};
        let mut c = match self.connect(Encoding::Json) {
            Ok(c) => c,
            Err(first) => {
                // The daemon may have restarted between reading daemon.json and
                // connecting: read it again, once, and try the new address.
                std::thread::sleep(Duration::from_millis(200));
                let again = find(&self.data_dir)?;
                again.connect(Encoding::Json).map_err(|second| {
                    CallError::NotRunning(if again.port == self.port {
                        first
                    } else {
                        second
                    })
                })?
            }
        };
        c.named(&client_name(std::env::var("MASON_TASK").ok().as_deref()));
        c.hello(0, true).map_err(CallError::Io)?;
        let cmd = Command {
            id: String::new(),
            body: Some(command::Body::Raw(Raw {
                method: method.into(),
                path: path.into(),
                json: body.map(|b| b.to_string()).unwrap_or_default(),
            })),
            // Who is acting and why, for the record of interventions (Part 10).
            actor: std::env::var("MASON_AS").unwrap_or_default(),
            reason: std::env::var("MASON_REASON").unwrap_or_default(),
        };
        let (r, _) = c
            .command(cmd, Duration::from_secs(120))
            .map_err(CallError::Io)?;
        c.close();
        if !r.ok {
            return Err(CallError::Api(
                r.status as u16,
                if r.error.is_empty() {
                    "request failed".into()
                } else {
                    r.error
                },
            ));
        }
        Ok(serde_json::from_str(&r.json).unwrap_or(Value::Null))
    }
}

impl Daemon {
    /// `POST path` with `bytes` as the body (a file for a task): the client socket carries JSON
    /// only, so this one request is plain HTTP on the loopback listener.
    pub fn upload(&self, path: &str, bytes: &[u8]) -> Result<Value, CallError> {
        use std::io::{Read, Write};
        let io = |e: std::io::Error| CallError::Io(format!("cannot send the file to masond: {e}"));
        let mut s = std::net::TcpStream::connect(("127.0.0.1", self.port)).map_err(io)?;
        s.set_read_timeout(Some(Duration::from_secs(120)))
            .map_err(io)?;
        s.set_write_timeout(Some(Duration::from_secs(120)))
            .map_err(io)?;
        let (name, value) = if self.token.is_empty() {
            ("x-mason-secret", &self.secret)
        } else {
            ("x-mason-run-token", &self.token)
        };
        let head = format!(
            "POST {path} HTTP/1.1\r\nhost: 127.0.0.1:{}\r\n{name}: {value}\r\n\
             content-type: application/octet-stream\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n",
            self.port,
            bytes.len()
        );
        // A refusal may come before the body is read: the answer says why, not the write error.
        let sent = s
            .write_all(head.as_bytes())
            .and_then(|()| s.write_all(bytes));
        let mut raw = Vec::new();
        let read = s.read_to_end(&mut raw);
        answer(&raw).ok_or_else(|| {
            sent.and(read.map(drop))
                .err()
                .map_or_else(|| CallError::Io("masond sent no answer".into()), io)
        })?
    }
}

/// The result an HTTP response carries; `None` when it is not one.
fn answer(raw: &[u8]) -> Option<Result<Value, CallError>> {
    let text = String::from_utf8_lossy(raw);
    let (head, body) = text.split_once("\r\n\r\n")?;
    let status: u16 = head.split_whitespace().nth(1)?.parse().ok()?;
    let v: Option<Value> = serde_json::from_str(body).ok();
    Some(if (200..300).contains(&status) {
        Ok(v.unwrap_or(Value::Null))
    } else {
        let why = v
            .and_then(|v| v["error"].as_str().map(String::from))
            .unwrap_or_else(|| body.trim().to_string());
        Err(CallError::Api(status, why))
    })
}

/// `s` as one path segment or query value.
pub fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_reads_the_owner_secret_and_says_so_when_it_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let pid = std::process::id();
        std::fs::write(
            dir.path().join("daemon.json"),
            format!(r#"{{"pid":{pid},"port":4000}}"#),
        )
        .unwrap();
        match find(dir.path()) {
            Err(CallError::Io(m)) => assert!(m.contains("owner.secret"), "{m}"),
            _ => panic!("a missing secret must be an error"),
        }
        std::fs::write(dir.path().join("owner.secret"), "abc\n").unwrap();
        let d = find(dir.path()).ok().unwrap();
        assert_eq!((d.port, d.secret.as_str()), (4000, "abc"));
    }

    #[test]
    fn an_upload_answer_is_read_and_a_name_is_encoded() {
        let ok = b"HTTP/1.1 200 OK\r\ncontent-length: 8\r\n\r\n{\"a\": 1}";
        assert_eq!(answer(ok).unwrap().ok().unwrap()["a"], 1);
        let no = b"HTTP/1.1 413 Payload Too Large\r\n\r\n{\"error\": \"25 MB\"}";
        match answer(no).unwrap() {
            Err(CallError::Api(413, m)) => assert_eq!(m, "25 MB"),
            _ => panic!("a refusal is an error"),
        }
        assert!(answer(b"").is_none());
        assert_eq!(percent_encode("a b (2)+.png"), "a%20b%20%282%29%2B.png");
    }

    #[test]
    fn a_tasks_step_names_its_task() {
        assert_eq!(client_name(None), "cli");
        assert_eq!(client_name(Some("")), "cli");
        assert_eq!(client_name(Some("1144")), "agent:1144");
    }
}
