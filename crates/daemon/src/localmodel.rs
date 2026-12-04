// SPDX-License-Identifier: GPL-3.0-or-later

//! Local model accounts (task 1635): a `claude` account with `server`, `endpoint` and `model`
//! drives a local model through the Claude CLI. This module holds what the daemon needs of
//! one: the base URL the CLI gets, the allowlist entry, and the availability probe.
//!
//! The probe is one plain HTTP/1.0 GET per server kind (documented in `docs/local-models.md`):
//!
//! | server     | request          | up when                                        |
//! |------------|------------------|------------------------------------------------|
//! | `ollama`   | `/api/tags`      | 200 and `models[].name` holds the model        |
//! | `llamacpp` | `/health`        | 200 (503 is "still loading the model")         |
//! | `openai`   | `/v1/models`     | 200 and `data[].id` holds the model            |
//!
//! `judge` and the URL helpers are pure; only `probe` opens a connection.

use crate::providers::ServerKind;
use std::io::{Read, Write};
use std::time::Duration;

/// The base URL the Claude CLI gets: the endpoint without a trailing slash or `/v1`.
pub fn base_url(endpoint: &str) -> String {
    let e = endpoint.trim_end_matches('/');
    e.strip_suffix("/v1")
        .unwrap_or(e)
        .trim_end_matches('/')
        .to_string()
}

/// `host:port` of an http endpoint (port 80 when it names none): the entry the session's
/// network allowlist gains.
pub fn host_port(endpoint: &str) -> Option<String> {
    let rest = endpoint.strip_prefix("http://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() {
        return None;
    }
    Some(if authority.contains(':') {
        authority.to_string()
    } else {
        format!("{authority}:80")
    })
}

/// A session's network allowlist with a local model's `host:port` added: exactly that entry,
/// once, and nothing else.
pub fn allowlist(mut hosts: Vec<String>, endpoint: Option<&str>) -> Vec<String> {
    if let Some(hp) = endpoint.and_then(host_port) {
        if !hosts.contains(&hp) {
            hosts.push(hp);
        }
    }
    hosts
}

/// The path the probe asks for.
pub fn probe_path(server: ServerKind) -> &'static str {
    match server {
        ServerKind::Ollama => "/api/tags",
        ServerKind::LlamaCpp => "/health",
        ServerKind::OpenAi => "/v1/models",
    }
}

fn names_in(body: &str, list: &str, key: &str) -> Vec<String> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get(list).and_then(|l| {
                l.as_array().map(|a| {
                    a.iter()
                        .filter_map(|m| m.get(key).and_then(|n| n.as_str()).map(String::from))
                        .collect()
                })
            })
        })
        .unwrap_or_default()
}

/// Does a model name match one the server lists? Ollama lists `name:tag` and takes a bare
/// name for `:latest`.
fn has_model(listed: &[String], model: &str) -> bool {
    listed.iter().any(|n| {
        n == model || n.strip_suffix(":latest") == Some(model) || n == &format!("{model}:latest")
    })
}

/// What the server's answer says: `Ok` when it is up and the model is there, else why not.
pub fn judge(server: ServerKind, model: &str, status: u16, body: &str) -> Result<(), String> {
    match server {
        ServerKind::LlamaCpp => match status {
            200 => Ok(()),
            503 => Err("the llama.cpp server is still loading its model".into()),
            s => Err(format!("the llama.cpp server answered {s} to /health")),
        },
        ServerKind::Ollama | ServerKind::OpenAi => {
            if status != 200 {
                return Err(format!(
                    "the server answered {status} to {}",
                    probe_path(server)
                ));
            }
            let listed = if server == ServerKind::Ollama {
                names_in(body, "models", "name")
            } else {
                names_in(body, "data", "id")
            };
            if has_model(&listed, model) {
                Ok(())
            } else {
                Err(format!("the server does not list the model {model:?}"))
            }
        }
    }
}

/// Ask the server. `Err` says why it is not available (unreachable, or the model is missing).
pub fn probe(endpoint: &str, server: ServerKind, model: &str) -> Result<(), String> {
    let hp = host_port(endpoint).ok_or_else(|| format!("endpoint {endpoint:?} has no host"))?;
    let down = |e: String| format!("local model server at {hp} is not available: {e}");
    let mut s = mason_adapter_api::netguard::connect(&hp).map_err(|e| down(e.to_string()))?;
    let t = Some(Duration::from_secs(5));
    let _ = s.set_read_timeout(t);
    let _ = s.set_write_timeout(t);
    let host = hp.rsplit_once(':').map_or(hp.as_str(), |h| h.0);
    let req = format!(
        "GET {} HTTP/1.0\r\nHost: {host}\r\nAccept: application/json\r\nConnection: close\r\n\r\n",
        probe_path(server)
    );
    s.write_all(req.as_bytes())
        .map_err(|e| down(e.to_string()))?;
    let mut raw = Vec::new();
    // A cut-off read still leaves what arrived to judge.
    let _ = s.take(4 << 20).read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw);
    let status = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| down("no HTTP answer".into()))?;
    let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    judge(server, model, status, body).map_err(|e| format!("{hp}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn urls() {
        for (e, b) in [
            ("http://h:1", "http://h:1"),
            ("http://h:1/", "http://h:1"),
            ("http://h:1/v1", "http://h:1"),
            ("http://h:1/v1/", "http://h:1"),
        ] {
            assert_eq!(base_url(e), b);
        }
        assert_eq!(
            host_port("http://127.0.0.1:11434/v1").unwrap(),
            "127.0.0.1:11434"
        );
        assert_eq!(host_port("http://nas.local").unwrap(), "nas.local:80");
        assert_eq!(host_port("https://x"), None);
    }

    #[test]
    fn the_allowlist_gains_exactly_the_endpoint() {
        let base = vec!["api.anthropic.com".to_string(), "github.com".to_string()];
        assert_eq!(allowlist(base.clone(), None), base);
        let got = allowlist(base.clone(), Some("http://127.0.0.1:11434/v1"));
        assert_eq!(got.len(), 3);
        assert_eq!(&got[..2], &base[..]);
        assert_eq!(got[2], "127.0.0.1:11434");
        assert_eq!(allowlist(got.clone(), Some("http://127.0.0.1:11434")), got);
        assert!(mason_adapters::egress::decide("127.0.0.1", 11434, &got));
        assert!(!mason_adapters::egress::decide("127.0.0.1", 22, &got));
    }

    #[test]
    fn judging_each_kind() {
        let tags = r#"{"models":[{"name":"qwen3-coder:30b"},{"name":"tiny:latest"}]}"#;
        assert!(judge(ServerKind::Ollama, "qwen3-coder:30b", 200, tags).is_ok());
        assert!(judge(ServerKind::Ollama, "tiny", 200, tags).is_ok());
        assert!(judge(ServerKind::Ollama, "other", 200, tags).is_err());
        assert!(judge(ServerKind::Ollama, "tiny", 500, tags).is_err());
        assert!(judge(ServerKind::Ollama, "tiny", 200, "not json").is_err());
        let ids = r#"{"data":[{"id":"m1"}]}"#;
        assert!(judge(ServerKind::OpenAi, "m1", 200, ids).is_ok());
        assert!(judge(ServerKind::OpenAi, "m2", 200, ids).is_err());
        assert!(judge(ServerKind::LlamaCpp, "x", 200, "{}").is_ok());
        assert!(judge(ServerKind::LlamaCpp, "x", 503, "{}").is_err());
    }

    /// A stand-in server on loopback that answers every request with `status` and `body`.
    fn serve(status: u16, body: &'static str) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for c in l.incoming() {
                let Ok(mut c) = c else { return };
                let mut buf = [0u8; 2048];
                let _ = c.read(&mut buf);
                let _ = write!(
                    c,
                    "HTTP/1.0 {status} X\r\nContent-Type: application/json\r\n\r\n{body}"
                );
            }
        });
        url
    }

    #[test]
    fn probe_up_down_and_model_missing() {
        let up = serve(200, r#"{"models":[{"name":"qwen"}]}"#);
        assert!(probe(&up, ServerKind::Ollama, "qwen").is_ok());
        let e = probe(&up, ServerKind::Ollama, "absent").unwrap_err();
        assert!(e.contains("absent"), "{e}");
        // A port nobody listens on: bind, note it, drop.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let gone = format!("http://{}", l.local_addr().unwrap());
        drop(l);
        let e = probe(&gone, ServerKind::Ollama, "qwen").unwrap_err();
        assert!(e.contains("not available"), "{e}");
        let loading = serve(503, "{}");
        assert!(probe(&loading, ServerKind::LlamaCpp, "x").is_err());
        let ok = serve(200, r#"{"status":"ok"}"#);
        assert!(probe(&ok, ServerKind::LlamaCpp, "x").is_ok());
    }
}
