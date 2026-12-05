// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason provider bench` (task 1636): what a model server does, measured, and the history of
//! those measurements.
//!
//! The server side is two streamed `POST /v1/chat/completions` requests (Ollama, llama.cpp and
//! `mlx_lm.server` all answer that path):
//!
//! - **time to first token** at a long prompt (30K tokens by default): `max_tokens` 1, the time
//!   from sending the request to the first streamed token;
//! - **decode speed**: a short prompt, 256 tokens; tokens after the first, divided by the time
//!   between the first and the last. The count is the server's `usage.completion_tokens` when it
//!   sends one, else the number of streamed chunks that carried text.
//!
//! The agent-task side (contract submissions accepted, checks passed) is run by the CLI through
//! the real Claude adapter (`crates/cli/src/provider_bench.rs`) and joins the same [`Entry`].
//! History is one JSON line per run in `<data dir>/bench/<account>.jsonl`; the last run's decode
//! speed goes into the account's `speed_tps` in `providers.toml`.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Prompt size of the time-to-first-token measurement.
pub const LONG_PROMPT_TOKENS: u64 = 30_000;

/// Filler text of about `tokens` tokens (one sentence is about a dozen).
pub fn filler(tokens: u64) -> String {
    let mut s = String::new();
    for i in 0..=(tokens / 12) {
        s.push_str(&format!(
            "Line {i}: the quick brown fox number {} jumps over the lazy dog.\n",
            i * 7 % 101
        ));
    }
    s
}

/// A streamed answer, as far as it came: when each text chunk arrived, and the usage.
#[derive(Debug, Default, PartialEq)]
pub struct Streamed {
    /// Time of each chunk that carried text, from the request being sent.
    pub chunks: Vec<Duration>,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
}

/// What one server line (`data: {...}`) adds. Pure.
pub fn take_line(line: &str, at: Duration, out: &mut Streamed) {
    let Some(j) = line.trim().strip_prefix("data:") else {
        return;
    };
    let Ok(v) = serde_json::from_str::<Value>(j.trim()) else {
        return;
    };
    let delta = &v["choices"][0]["delta"];
    let text = |k: &str| delta[k].as_str().is_some_and(|t| !t.is_empty());
    if text("content") || text("reasoning_content") || text("reasoning") {
        out.chunks.push(at);
    }
    if let Some(n) = v["usage"]["prompt_tokens"].as_u64() {
        out.prompt_tokens = Some(n);
    }
    if let Some(n) = v["usage"]["completion_tokens"].as_u64() {
        out.completion_tokens = Some(n);
    }
}

fn stream(
    endpoint: &str,
    model: &str,
    prompt: &str,
    max_tokens: u64,
    limit: Duration,
) -> Result<Streamed, String> {
    let hp = crate::localmodel::host_port(endpoint)
        .ok_or_else(|| format!("endpoint {endpoint:?} has no host"))?;
    let mut s = mason_adapter_api::netguard::connect(&hp).map_err(|e| format!("{hp}: {e}"))?;
    let _ = s.set_read_timeout(Some(limit));
    let _ = s.set_write_timeout(Some(Duration::from_secs(30)));
    let body = json!({
        "model": model, "stream": true, "max_tokens": max_tokens, "temperature": 0,
        "stream_options": {"include_usage": true},
        "messages": [{"role": "user", "content": prompt}],
    })
    .to_string();
    let host = hp.rsplit_once(':').map_or(hp.as_str(), |h| h.0);
    let head = format!(
        "POST /v1/chat/completions HTTP/1.0\r\nHost: {host}\r\nContent-Type: application/json\r\n\
         Accept: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let began = Instant::now();
    s.write_all(head.as_bytes())
        .and_then(|_| s.write_all(body.as_bytes()))
        .map_err(|e| format!("{hp}: {e}"))?;
    let mut r = BufReader::new(s);
    let mut status = String::new();
    r.read_line(&mut status).map_err(|e| format!("{hp}: {e}"))?;
    let code = status
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| format!("{hp}: no HTTP answer"))?;
    if code != 200 {
        return Err(format!("{hp}: the server answered {code}"));
    }
    let mut out = Streamed::default();
    let mut line = String::new();
    loop {
        line.clear();
        match r.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => take_line(&line, began.elapsed(), &mut out),
            // A read that timed out after some chunks still has them to judge.
            Err(_) => break,
        }
    }
    Ok(out)
}

/// Time to first token at a prompt of about `tokens` tokens: `(milliseconds, prompt tokens)`;
/// the prompt size is the server's count when it gave one.
pub fn ttft(
    endpoint: &str,
    model: &str,
    tokens: u64,
    limit: Duration,
) -> Result<(u64, u64), String> {
    let prompt = format!("{}\nAnswer with the single word: ok", filler(tokens));
    let s = stream(endpoint, model, &prompt, 1, limit)?;
    let first = s
        .chunks
        .first()
        .ok_or("the server streamed no token for the long prompt")?;
    Ok((first.as_millis() as u64, s.prompt_tokens.unwrap_or(tokens)))
}

/// Decode speed in tokens per second. Pure.
pub fn tps_of(s: &Streamed) -> Option<f64> {
    let (first, last) = (s.chunks.first()?, s.chunks.last()?);
    let n = s.completion_tokens.unwrap_or(s.chunks.len() as u64);
    let span = last.checked_sub(*first)?.as_secs_f64();
    (n > 1 && span > 0.0).then(|| (n - 1) as f64 / span)
}

pub fn decode_tps(endpoint: &str, model: &str, limit: Duration) -> Result<f64, String> {
    let s = stream(
        endpoint,
        model,
        "Count from 1 to 300 in words, separated by spaces. Do not write anything else.",
        256,
        limit,
    )?;
    tps_of(&s).ok_or_else(|| "the server streamed too little to time its decoding".into())
}

/// One bench run of an account.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub at_ms: u64,
    pub account: String,
    pub model: String,
    pub server: String,
    pub decode_tps: Option<f64>,
    pub ttft_ms: Option<u64>,
    pub prompt_tokens: Option<u64>,
    /// `(accepted, run)` explore submissions, then develop submissions.
    pub explore: (u32, u32),
    pub develop: (u32, u32),
    /// `(passed, run)` of the develop tasks' checks.
    pub checks: (u32, u32),
}

impl Entry {
    pub fn to_json(&self) -> Value {
        json!({
            "at_ms": self.at_ms, "account": self.account, "model": self.model,
            "server": self.server, "decode_tps": self.decode_tps, "ttft_ms": self.ttft_ms,
            "prompt_tokens": self.prompt_tokens,
            "explore": [self.explore.0, self.explore.1],
            "develop": [self.develop.0, self.develop.1],
            "checks": [self.checks.0, self.checks.1],
        })
    }

    pub fn from_json(v: &Value) -> Option<Entry> {
        let pair = |k: &str| -> (u32, u32) {
            (
                v[k][0].as_u64().unwrap_or(0) as u32,
                v[k][1].as_u64().unwrap_or(0) as u32,
            )
        };
        Some(Entry {
            at_ms: v["at_ms"].as_u64()?,
            account: v["account"].as_str()?.to_string(),
            model: v["model"].as_str().unwrap_or_default().to_string(),
            server: v["server"].as_str().unwrap_or_default().to_string(),
            decode_tps: v["decode_tps"].as_f64(),
            ttft_ms: v["ttft_ms"].as_u64(),
            prompt_tokens: v["prompt_tokens"].as_u64(),
            explore: pair("explore"),
            develop: pair("develop"),
            checks: pair("checks"),
        })
    }

    /// One line for the report and for doctor.
    pub fn line(&self) -> String {
        let tps = self
            .decode_tps
            .map_or("decode speed not measured".to_string(), |t| {
                format!("{t:.1} tokens/s decoding")
            });
        let ttft = self.ttft_ms.map_or("no first-token time".to_string(), |m| {
            format!(
                "first token after {:.1} s at {} tokens",
                m as f64 / 1000.0,
                self.prompt_tokens.unwrap_or(0)
            )
        });
        format!(
            "{} ({}): {tps}; {ttft}; explore {}/{} accepted, develop {}/{} accepted, checks {}/{} passed",
            self.model,
            self.server,
            self.explore.0,
            self.explore.1,
            self.develop.0,
            self.develop.1,
            self.checks.0,
            self.checks.1
        )
    }
}

pub fn history_path(data_dir: &Path, account: &str) -> PathBuf {
    data_dir.join("bench").join(format!("{account}.jsonl"))
}

pub fn append(data_dir: &Path, e: &Entry) -> std::io::Result<()> {
    let p = history_path(data_dir, &e.account);
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)?;
    writeln!(f, "{}", e.to_json())
}

/// The runs of an account, oldest first. A line that does not read is skipped.
pub fn history(data_dir: &Path, account: &str) -> Vec<Entry> {
    std::fs::read_to_string(history_path(data_dir, account))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| Entry::from_json(&v))
        .collect()
}

/// Write `speed_tps` into the account's table in `providers.toml`, keeping the rest of the file.
pub fn record_speed(config_dir: &Path, account: &str, tps: f64) -> Result<(), String> {
    let path = config_dir.join("providers.toml");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let t = doc
        .get_mut("provider")
        .and_then(|p| p.get_mut(account))
        .and_then(|a| a.as_table_like_mut())
        .ok_or_else(|| format!("no [provider.{account}] in {}", path.display()))?;
    t.insert("speed_tps", toml_edit::value((tps * 10.0).round() / 10.0));
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, doc.to_string()).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn lines_and_speed() {
        let mut s = Streamed::default();
        take_line(": keep-alive", ms(1), &mut s);
        take_line(
            r#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#,
            ms(5),
            &mut s,
        );
        take_line(
            r#"data: {"choices":[{"delta":{"content":"a"}}]}"#,
            ms(100),
            &mut s,
        );
        take_line(
            r#"data: {"choices":[{"delta":{"content":"b"}}]}"#,
            ms(600),
            &mut s,
        );
        take_line(
            r#"data: {"choices":[{"delta":{"content":"c"}}]}"#,
            ms(1100),
            &mut s,
        );
        take_line(
            r#"data: {"usage":{"prompt_tokens":9,"completion_tokens":3}}"#,
            ms(1200),
            &mut s,
        );
        take_line("data: [DONE]", ms(1300), &mut s);
        assert_eq!(s.chunks, vec![ms(100), ms(600), ms(1100)]);
        assert_eq!((s.prompt_tokens, s.completion_tokens), (Some(9), Some(3)));
        // Two tokens after the first in one second.
        assert_eq!(tps_of(&s), Some(2.0));
        assert_eq!(tps_of(&Streamed::default()), None);
    }

    #[test]
    fn the_filler_is_about_the_size_asked() {
        let f = filler(30_000);
        let words = f.split_whitespace().count() as u64;
        assert!((20_000..60_000).contains(&words), "{words}");
    }

    /// A stand-in server on loopback that streams `n` text chunks for every request.
    fn stand_in(n: usize) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for c in l.incoming() {
                let Ok(mut c) = c else { return };
                // Read the head and the body (its length is in the head).
                let mut got = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let k = c.read(&mut buf).unwrap_or(0);
                    got.extend_from_slice(&buf[..k]);
                    let text = String::from_utf8_lossy(&got).to_string();
                    if let Some((h, b)) = text.split_once("\r\n\r\n") {
                        let len = h
                            .lines()
                            .find_map(|l| l.strip_prefix("Content-Length: "))
                            .and_then(|n| n.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if b.len() >= len {
                            break;
                        }
                    }
                    if k == 0 {
                        break;
                    }
                }
                let _ = write!(
                    c,
                    "HTTP/1.0 200 OK\r\nContent-Type: text/event-stream\r\n\r\n"
                );
                for i in 0..n {
                    let _ = write!(
                        c,
                        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"t{i} \"}}}}]}}\n\n"
                    );
                    let _ = c.flush();
                    std::thread::sleep(Duration::from_millis(2));
                }
                let _ = write!(
                    c,
                    "data: {{\"usage\":{{\"prompt_tokens\":30011,\"completion_tokens\":{n}}}}}\n\ndata: [DONE]\n\n"
                );
            }
        });
        url
    }

    #[test]
    fn measuring_a_stand_in_server() {
        let url = stand_in(20);
        let (t, p) = ttft(&url, "m", 30_000, Duration::from_secs(30)).unwrap();
        assert_eq!(p, 30011);
        // Only that it was measured: no assertion on how long it took.
        let _ = t;
        let tps = decode_tps(&url, "m", Duration::from_secs(30)).unwrap();
        assert!(tps > 0.0);
    }

    #[test]
    fn an_error_status_is_an_error() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            if let Ok((mut c, _)) = l.accept() {
                let mut b = [0u8; 4096];
                let _ = c.read(&mut b);
                let _ = write!(c, "HTTP/1.0 404 Not Found\r\n\r\n");
            }
        });
        let e = decode_tps(&url, "m", Duration::from_secs(5)).unwrap_err();
        assert!(e.contains("404"), "{e}");
    }

    #[test]
    fn history_and_the_speed_in_providers_toml() {
        let d = tempfile::tempdir().unwrap();
        let e = Entry {
            at_ms: 5,
            account: "m".into(),
            model: "qwen".into(),
            server: "ollama".into(),
            decode_tps: Some(41.25),
            ttft_ms: Some(9000),
            prompt_tokens: Some(30011),
            explore: (2, 2),
            develop: (1, 2),
            checks: (1, 2),
        };
        append(d.path(), &e).unwrap();
        let mut e2 = e.clone();
        e2.at_ms = 6;
        e2.decode_tps = None;
        append(d.path(), &e2).unwrap();
        assert_eq!(history(d.path(), "m"), vec![e.clone(), e2]);
        assert!(history(d.path(), "other").is_empty());
        assert!(e.line().contains("41.2 tokens/s") || e.line().contains("41.3 tokens/s"));
        assert!(e.line().contains("checks 1/2 passed"));

        std::fs::write(
            d.path().join("providers.toml"),
            "# mine\n[provider.m]\nadapter = \"claude\" # keep\nbilling = \"free\"\n[provider.o]\nadapter = \"codex\"\nbilling = \"api\"\n",
        )
        .unwrap();
        record_speed(d.path(), "m", 41.25).unwrap();
        let t = std::fs::read_to_string(d.path().join("providers.toml")).unwrap();
        assert!(
            t.contains("# mine") && t.contains("# keep") && t.contains("speed_tps = 41."),
            "{t}"
        );
        assert!(record_speed(d.path(), "zz", 1.0).is_err());
        let accounts = crate::providers::load(d.path()).unwrap();
        assert!(accounts
            .iter()
            .find(|a| a.name == "m")
            .unwrap()
            .speed_tps
            .is_some());
    }
}
