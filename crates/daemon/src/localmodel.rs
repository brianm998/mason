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
//! | `mlx`      | `/v1/models`     | as `openai` (`mlx_lm.server`)                  |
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
        ServerKind::OpenAi | ServerKind::Mlx => "/v1/models",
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
pub(crate) fn has_model(listed: &[String], model: &str) -> bool {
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
        ServerKind::Ollama | ServerKind::OpenAi | ServerKind::Mlx => {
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
    probe_within(endpoint, server, model, Duration::from_secs(5))
}

/// Connect to `hp` (`host:port`), trying each address once for at most `limit`.
fn connect_within(hp: &str, limit: Duration) -> std::io::Result<std::net::TcpStream> {
    use std::net::ToSocketAddrs;
    let mut last = None;
    for a in hp.to_socket_addrs()? {
        match std::net::TcpStream::connect_timeout(&a, limit) {
            Ok(s) => return Ok(s),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no address")))
}

/// [`probe`] with its own time limit.
pub fn probe_within(
    endpoint: &str,
    server: ServerKind,
    model: &str,
    limit: Duration,
) -> Result<(), String> {
    let hp = host_port(endpoint).ok_or_else(|| format!("endpoint {endpoint:?} has no host"))?;
    let down = |e: String| format!("local model server at {hp} is not available: {e}");
    // The guard's check first, then a connect that gives up within the limit (a bare connect
    // waits about 75 s on an address that does not answer).
    mason_adapter_api::netguard::check(&hp).map_err(|e| down(e.to_string()))?;
    let mut s = connect_within(&hp, limit).map_err(|e| down(e.to_string()))?;
    let t = Some(limit);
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

/// The models Ollama has loaded in memory now (`/api/ps`); `None` for any other server, or when
/// it cannot be asked.
pub fn ollama_loaded(endpoint: &str, limit: Duration) -> Option<Vec<String>> {
    let (status, body) = get(endpoint, "/api/ps", limit).ok()?;
    (status == 200).then(|| names_in(&body, "models", "name"))
}

/// One plain GET: the status and the body.
pub fn get(endpoint: &str, path: &str, limit: Duration) -> Result<(u16, String), String> {
    let hp = host_port(endpoint).ok_or_else(|| format!("endpoint {endpoint:?} has no host"))?;
    mason_adapter_api::netguard::check(&hp).map_err(|e| e.to_string())?;
    let mut s = connect_within(&hp, limit).map_err(|e| e.to_string())?;
    let _ = s.set_read_timeout(Some(limit));
    let _ = s.set_write_timeout(Some(limit));
    let host = hp.rsplit_once(':').map_or(hp.as_str(), |h| h.0);
    let req = format!(
        "GET {path} HTTP/1.0\r\nHost: {host}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    let _ = s.take(4 << 20).read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw);
    let status = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or("no HTTP answer")?;
    Ok((
        status,
        text.split_once("\r\n\r\n")
            .map_or("", |(_, b)| b)
            .to_string(),
    ))
}

/// A model account's place: where its server is, which model, which kind. For an account with
/// `endpoint` that is what providers.toml says; for one with `node` it is the node's address
/// and `[nodes.<name>.llm]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub endpoint: String,
    pub model: String,
    pub server: ServerKind,
}

/// Pure: an account's place, given the node address (`host`, from `nodes::node_host`) and the
/// node's `[nodes.<name>.llm]` when the account names a node. `Err` says what is missing.
pub fn place_of(
    a: &crate::providers::Account,
    host: Option<&str>,
    llm: Option<&crate::config::LlmCfg>,
) -> Option<Result<Place, String>> {
    if let Some((e, m, k)) = a.local_model() {
        return Some(Ok(Place {
            endpoint: e.to_string(),
            model: m.to_string(),
            server: k,
        }));
    }
    let node = a.node.as_deref()?;
    Some((|| {
        let llm = llm.ok_or_else(|| {
            format!("daemon.toml has no [nodes.{node}.llm] for the account's node {node:?}")
        })?;
        let host = host.ok_or_else(|| format!("the node {node:?} is not paired"))?;
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        Ok(Place {
            endpoint: format!("http://{host}:{}", llm.port),
            model: a.model.clone().unwrap_or_else(|| llm.model.clone()),
            server: a.server.unwrap_or(llm.server),
        })
    })())
}

/// The place of `account` on this daemon (`None`: not a model account).
pub fn place(
    d: &crate::daemon::Daemon,
    a: &crate::providers::Account,
) -> Option<Result<Place, String>> {
    let host = a
        .node
        .as_deref()
        .and_then(|n| crate::nodes::node_host(d, n));
    let cfg = a.node.as_ref().map(|_| d.nodes.cfg(&d.cfg.config_dir));
    let llm = a
        .node
        .as_deref()
        .and_then(|n| cfg.as_ref().and_then(|c| c.llm.get(n)));
    place_of(a, host.as_deref(), llm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn an_account_with_a_node_resolves_to_the_nodes_address_and_model() {
        let acct = |extra: &str| {
            crate::providers::parse_providers(&format!(
                "[provider.m]\nadapter=\"claude\"\nbilling=\"free\"\nnode=\"studio\"\n{extra}"
            ))
            .unwrap()
            .remove(0)
        };
        let llm = crate::config::parse_nodes(
            "[nodes.studio.llm]\nserver=\"mlx\"\nport=8081\nmodel=\"big\"\n",
        )
        .unwrap()
        .llm
        .remove("studio")
        .unwrap();
        let p = place_of(&acct(""), Some("10.0.0.7"), Some(&llm))
            .unwrap()
            .unwrap();
        assert_eq!(
            p,
            Place {
                endpoint: "http://10.0.0.7:8081".into(),
                model: "big".into(),
                server: ServerKind::Mlx
            }
        );
        // The account may pick another model on the node's server.
        let p = place_of(&acct("model=\"small\"\n"), Some("h.local"), Some(&llm))
            .unwrap()
            .unwrap();
        assert_eq!(
            (p.endpoint.as_str(), p.model.as_str()),
            ("http://h.local:8081", "small")
        );
        let e = place_of(&acct(""), None, Some(&llm)).unwrap().unwrap_err();
        assert!(e.contains("not paired"), "{e}");
        let e = place_of(&acct(""), Some("h"), None).unwrap().unwrap_err();
        assert!(e.contains("nodes.studio.llm"), "{e}");
        // An account with neither is not a model account.
        let plain = crate::providers::parse_providers(
            "[provider.p]\nadapter=\"claude\"\nbilling=\"subscription\"\n",
        )
        .unwrap()
        .remove(0);
        assert!(place_of(&plain, Some("h"), Some(&llm)).is_none());
    }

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
