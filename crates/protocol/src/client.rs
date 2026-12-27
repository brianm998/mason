// SPDX-License-Identifier: GPL-3.0-or-later

//! A blocking client for the protocol's WebSocket: what the command line, the
//! conformance runner and the tests use. It speaks either encoding.

use crate::*;
use std::net::TcpStream;
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

pub struct Client {
    ws: WebSocket<TcpStream>,
    enc: Encoding,
    next_id: u64,
    actor: String,
    name: String,
}

fn io(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// The upgrade request: the loopback URL and the secret header, nothing browser-like.
pub fn upgrade_request(
    port: u16,
    secret: &str,
) -> Result<tungstenite::handshake::client::Request, String> {
    upgrade_request_with(port, "x-mason-secret", secret)
}

/// As `upgrade_request`, with the credential in `header`: `x-mason-secret` for the owner secret,
/// `x-mason-run-token` for a step's run token (#2378).
pub fn upgrade_request_with(
    port: u16,
    header: &'static str,
    value: &str,
) -> Result<tungstenite::handshake::client::Request, String> {
    use tungstenite::client::IntoClientRequest;
    let mut req = format!("ws://127.0.0.1:{port}/ws")
        .into_client_request()
        .map_err(io)?;
    let value = value.trim();
    if !value.is_empty() {
        req.headers_mut().insert(
            header,
            value
                .parse()
                .map_err(|_| format!("{header} is not a header value"))?,
        );
    }
    Ok(req)
}

impl Client {
    /// Connect without a secret: only a `--demo` daemon accepts that.
    pub fn connect(port: u16, enc: Encoding) -> Result<Client, String> {
        Client::connect_with(port, enc, "")
    }

    /// Connect to the daemon on loopback, presenting its owner secret (`owner.secret` beside
    /// `daemon.json`) as an upgrade header; an empty secret sends none. No `Origin` is sent: the daemon refuses any.
    pub fn connect_with(port: u16, enc: Encoding, secret: &str) -> Result<Client, String> {
        Client::connect_credential(port, enc, "x-mason-secret", secret)
    }

    /// Connect as a step's agent: the run token (`MASON_RUN_TOKEN`) in place of the owner secret.
    pub fn connect_with_token(port: u16, enc: Encoding, token: &str) -> Result<Client, String> {
        Client::connect_credential(port, enc, "x-mason-run-token", token)
    }

    /// Connect as a paired device: its token as the bearer. For a LAN router served without TLS,
    /// as a test serves it.
    pub fn connect_as_device(port: u16, enc: Encoding, token: &str) -> Result<Client, String> {
        let bearer = format!("Bearer {token}");
        Client::connect_credential(port, enc, "authorization", &bearer)
    }

    fn connect_credential(
        port: u16,
        enc: Encoding,
        header: &'static str,
        value: &str,
    ) -> Result<Client, String> {
        let stream = TcpStream::connect(("127.0.0.1", port))
            .map_err(|e| format!("cannot reach masond on 127.0.0.1:{port}: {e}"))?;
        let _ = stream.set_nodelay(true);
        let (ws, _) =
            tungstenite::client(upgrade_request_with(port, header, value)?, stream).map_err(io)?;
        Ok(Client {
            ws,
            enc,
            next_id: 1,
            actor: String::new(),
            name: "mason-client".into(),
        })
    }

    /// Say who this connection acts as in the hello; the welcome says if that is the owner.
    pub fn acting_as(&mut self, actor: &str) {
        self.actor = actor.to_string();
    }

    /// Name this client in the hello (`cli`, `agent:7`); the daemon records it with what
    /// the connection changes.
    pub fn named(&mut self, name: &str) {
        self.name = name.to_string();
    }

    fn timeout(&mut self, d: Option<Duration>) {
        let _ = self.ws.get_mut().set_read_timeout(d);
    }

    pub fn send(&mut self, m: &ClientMessage) -> Result<(), String> {
        let bytes = encode_client(m, self.enc);
        let msg = match self.enc {
            Encoding::Protobuf => Message::Binary(bytes.into()),
            Encoding::Json => Message::Text(String::from_utf8_lossy(&bytes).to_string().into()),
        };
        self.ws.send(msg).map_err(io)
    }

    /// The next message, or `None` if nothing came within `wait`.
    pub fn recv(&mut self, wait: Duration) -> Result<Option<ServerMessage>, String> {
        self.timeout(Some(wait.max(Duration::from_millis(1))));
        loop {
            match self.ws.read() {
                Ok(Message::Binary(b)) => return decode_server(&b, Encoding::Protobuf).map(Some),
                Ok(Message::Text(t)) => {
                    return decode_server(t.as_bytes(), Encoding::Json).map(Some)
                }
                Ok(Message::Close(_)) => return Err("the daemon closed the connection".into()),
                Ok(_) => continue,
                Err(tungstenite::Error::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None)
                }
                Err(e) => return Err(io(e)),
            }
        }
    }

    /// Say hello with the last sequence number seen; returns the welcome.
    pub fn hello(&mut self, last_seq: u64, commands_only: bool) -> Result<Welcome, String> {
        self.hello_as(PROTOCOL, last_seq, commands_only)
    }

    /// Say hello as a client that speaks `protocol` (for testing the version rules).
    pub fn hello_as(
        &mut self,
        protocol: u32,
        last_seq: u64,
        commands_only: bool,
    ) -> Result<Welcome, String> {
        self.send(&ClientMessage {
            body: Some(client_message::Body::Hello(Hello {
                protocol,
                last_seq,
                client: self.name.clone(),
                token: String::new(),
                commands_only,
                client_version: "dev".into(),
                actor: self.actor.clone(),
            })),
        })?;
        match self.recv(Duration::from_secs(10))? {
            Some(ServerMessage {
                body: Some(server_message::Body::Welcome(w)),
            }) => Ok(w),
            Some(ServerMessage {
                body: Some(server_message::Body::Error(e)),
            }) => Err(e.message),
            other => Err(format!("expected a welcome, got {other:?}")),
        }
    }

    pub fn subscribe(
        &mut self,
        views: &[ViewKind],
        project: &str,
        task: u64,
    ) -> Result<(), String> {
        self.subscribe_editor(views, project, task, "")
    }

    /// Subscribe with a step selected in the editor (for its inspector).
    pub fn subscribe_editor(
        &mut self,
        views: &[ViewKind],
        project: &str,
        task: u64,
        editor_step: &str,
    ) -> Result<(), String> {
        self.subscribe_spans(views, project, task, editor_step, 0, 0)
    }

    /// Subscribe with the spans of the CPU and disk histories (0: an hour).
    pub fn subscribe_spans(
        &mut self,
        views: &[ViewKind],
        project: &str,
        task: u64,
        editor_step: &str,
        cpu_span_ms: u64,
        disk_span_ms: u64,
    ) -> Result<(), String> {
        self.subscribe_full(
            views,
            project,
            task,
            editor_step,
            cpu_span_ms,
            disk_span_ms,
            true,
        )
    }

    /// Subscribe with everything, including whether history rows carry their bodies.
    #[allow(clippy::too_many_arguments)]
    pub fn subscribe_full(
        &mut self,
        views: &[ViewKind],
        project: &str,
        task: u64,
        editor_step: &str,
        cpu_span_ms: u64,
        disk_span_ms: u64,
        row_bodies: bool,
    ) -> Result<(), String> {
        self.send(&ClientMessage {
            body: Some(client_message::Body::Subscribe(Subscribe {
                views: views.iter().map(|v| *v as i32).collect(),
                project: project.into(),
                task,
                editor_step: editor_step.into(),
                cpu_span_ms,
                disk_span_ms,
                row_bodies,
                projects: vec![],
                session: 0,
                release: 0,
                ..Default::default()
            })),
        })
    }

    /// Subscribe to views and to the pushed updates of one owner chat session.
    pub fn subscribe_session(&mut self, views: &[ViewKind], session: u64) -> Result<(), String> {
        self.send(&ClientMessage {
            body: Some(client_message::Body::Subscribe(Subscribe {
                views: views.iter().map(|v| *v as i32).collect(),
                session,
                ..Default::default()
            })),
        })
    }

    /// Send a command and wait for its result, setting aside whatever else
    /// arrives meanwhile (returned in order).
    pub fn command(
        &mut self,
        mut c: Command,
        wait: Duration,
    ) -> Result<(CommandResult, Vec<ServerMessage>), String> {
        if c.id.is_empty() {
            c.id = format!("c{}", self.next_id);
            self.next_id += 1;
        }
        let id = c.id.clone();
        self.send(&ClientMessage {
            body: Some(client_message::Body::Command(c)),
        })?;
        let end = Instant::now() + wait;
        let mut other = vec![];
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("the daemon did not answer in time".into());
            }
            match self.recv(left)? {
                Some(ServerMessage {
                    body: Some(server_message::Body::Result(r)),
                }) if r.id == id => return Ok((r, other)),
                Some(m) => other.push(m),
                None => {}
            }
        }
    }

    pub fn close(mut self) {
        let _ = self.ws.close(None);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_upgrade_carries_the_secret_and_no_origin() {
        let r = super::upgrade_request(4000, "abc123\n").unwrap();
        assert_eq!(r.headers()["x-mason-secret"], "abc123");
        assert!(r.headers().get("origin").is_none());
        assert_eq!(r.headers()["host"], "127.0.0.1:4000");
    }
}
