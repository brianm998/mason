// SPDX-License-Identifier: GPL-3.0-or-later

//! OpenTelemetry export (s1417): off unless `[telemetry] otlp_endpoint` is set.
//!
//! One thread reads the event log behind the daemon, makes spans and measures with
//! `mason-telemetry`, and posts them to the collector as OTLP/JSON over plain HTTP. The log is
//! the queue: nothing is held in memory beyond one batch, and nothing else in the daemon waits
//! for the collector. A batch the collector does not take is logged and dropped.

use crate::config::OtlpEndpoint;
use crate::daemon::{now_ms, Daemon};
use mason_core::{StepRunId, TaskId};
use mason_telemetry::{
    claude_env, encode_metrics, encode_traces, histograms, Attr, Ids, Metric, Point, Span,
    SpanBuilder,
};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Events read from the log at a time.
const READ: usize = 5000;
/// Spans in one request.
const SPANS_PER_POST: usize = 512;
/// The slot gauges are sampled every this many reads of the log.
const SLOTS_EVERY: u32 = 10;
const CONNECT: Duration = Duration::from_secs(2);
const IO: Duration = Duration::from_secs(5);

/// The ids of this daemon's log: seeded by where it is kept and when it began, so they stay the
/// same across restarts and differ between daemons. `None` while the log is empty.
fn ids(d: &Daemon) -> Option<Ids> {
    let first = d.store.read_since(0, 1).ok()?.into_iter().next()?;
    Some(Ids::new(format!(
        "{}:{}",
        first.event.at.0,
        d.cfg.data_dir.display()
    )))
}

/// The step run an agent session is launched for.
pub struct Session<'a> {
    pub task: TaskId,
    pub run: StepRunId,
    pub project: &'a str,
    pub step: &'a str,
}

/// With an endpoint set, add to a Claude Code session's environment what makes it export to it,
/// under the span of this step run. Without one, `env` is left as it is.
pub fn agent_env(d: &Daemon, env: &mut Vec<(String, String)>, who: &Session) {
    let Some(endpoint) = &d.cfg.telemetry.otlp_endpoint else {
        return;
    };
    let Some(ids) = ids(d) else {
        return;
    };
    let add = claude_env(
        &endpoint.url,
        &ids.traceparent(who.task, who.run),
        &[
            ("mason.task", &who.task.0.to_string()),
            ("mason.run", &who.run.0.to_string()),
            ("mason.project", who.project),
            ("mason.step", who.step),
        ],
    );
    env.retain(|(k, _)| !add.iter().any(|(n, _)| n == k));
    env.extend(add);
}

/// Start the exporter, if there is anywhere to export to. Events already in the log are replayed
/// for their state only: what finished before this start is not sent again.
pub fn spawn(d: &Arc<Daemon>) {
    let Some(endpoint) = d.cfg.telemetry.otlp_endpoint.clone() else {
        return;
    };
    let every = d.cfg.telemetry.every;
    let start = match d.store.last_seq() {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("telemetry is off: cannot read the event log: {e}");
            return;
        }
    };
    let mut exporter: Option<Exporter> = None;
    let mut failing = false;
    let mut reads = 0u32;
    crate::bg::spawn_loop(d, "telemetry", move |weak| {
        std::thread::sleep(every);
        let Some(d) = weak.upgrade() else {
            return false;
        };
        if exporter.is_none() {
            exporter = ids(&d).map(|ids| Exporter {
                builder: SpanBuilder::new(ids),
                cursor: 0,
                start,
            });
        }
        if let Some(x) = &mut exporter {
            x.drain(&d, &endpoint, &mut failing);
        }
        if reads.is_multiple_of(SLOTS_EVERY) {
            let metrics = slots(&d.broker.snapshot(), now_ms());
            send(
                &endpoint,
                "/v1/metrics",
                &encode_metrics(&metrics),
                &mut failing,
            );
        }
        reads = reads.wrapping_add(1);
        true
    });
}

struct Exporter {
    builder: SpanBuilder,
    /// The last event fed to the builder.
    cursor: u64,
    /// The last event that was in the log when the daemon started.
    start: u64,
}

impl Exporter {
    /// Read everything new in the log and send what it finished.
    fn drain(&mut self, d: &Daemon, endpoint: &OtlpEndpoint, failing: &mut bool) {
        loop {
            let batch = match d.store.read_since(self.cursor, READ) {
                Ok(b) => b,
                Err(e) => {
                    tracing::warn!("telemetry: cannot read the event log: {e}");
                    return;
                }
            };
            if batch.is_empty() {
                return;
            }
            let (mut spans, mut measures) = (Vec::<Span>::new(), Vec::new());
            for se in batch {
                self.cursor = se.seq;
                let fed = self.builder.feed(&se.event);
                if se.seq > self.start {
                    spans.extend(fed.spans);
                    measures.extend(fed.measures);
                }
            }
            for chunk in spans.chunks(SPANS_PER_POST) {
                if !send(endpoint, "/v1/traces", &encode_traces(chunk), failing) {
                    break;
                }
            }
            if !measures.is_empty() {
                let body = encode_metrics(&histograms(&measures));
                send(endpoint, "/v1/metrics", &body, failing);
            }
        }
    }
}

/// The slot gauges from the broker's snapshot: used, limit and waiting, per resource.
fn slots(snapshot: &Value, at_ms: u64) -> Vec<Metric> {
    let list = |k: &str| snapshot[k].as_array().cloned().unwrap_or_default();
    let (resources, waiting) = (list("resources"), list("waiting"));
    let gauge = |name: &'static str, value: &dyn Fn(&Value, &str) -> u64| Metric {
        name,
        unit: "{slot}",
        points: resources
            .iter()
            .filter_map(|r| {
                let resource = r["name"].as_str()?;
                Some(Point::Gauge {
                    at_ms,
                    value: value(r, resource),
                    attrs: vec![("mason.resource", Attr::Text(resource.to_string()))],
                })
            })
            .collect(),
    };
    vec![
        gauge("mason.slots.used", &|r, _| r["used"].as_u64().unwrap_or(0)),
        gauge("mason.slots.limit", &|r, _| {
            r["limit"].as_u64().unwrap_or(0)
        }),
        // Requests, not units.
        gauge("mason.slots.waiting", &|_, name| {
            waiting
                .iter()
                .filter(|w| w["uses"].get(name).is_some())
                .count() as u64
        }),
    ]
}

/// Post one body. A failure is warned about once until a post succeeds again.
fn send(endpoint: &OtlpEndpoint, path: &str, body: &Value, failing: &mut bool) -> bool {
    match post(endpoint, path, body.to_string().as_bytes()) {
        Ok(()) => {
            *failing = false;
            true
        }
        Err(e) => {
            if !std::mem::replace(failing, true) {
                tracing::warn!(
                    "telemetry: {}{path} did not take a batch, which is dropped: {e}",
                    endpoint.url
                );
            } else {
                tracing::debug!("telemetry: a batch for {path} is dropped: {e}");
            }
            false
        }
    }
}

/// One HTTP/1.1 POST with timeouts; any 2xx answer is success.
fn post(endpoint: &OtlpEndpoint, path: &str, body: &[u8]) -> Result<(), String> {
    let began = Instant::now();
    let addrs = (endpoint.host.as_str(), endpoint.port)
        .to_socket_addrs()
        .map_err(|e| e.to_string())?;
    let mut last = "the host has no address".to_string();
    let mut stream = None;
    for a in addrs {
        match TcpStream::connect_timeout(&a, CONNECT) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => last = e.to_string(),
        }
    }
    let mut stream = stream.ok_or(last)?;
    stream.set_write_timeout(Some(IO)).ok();
    stream.set_read_timeout(Some(IO)).ok();
    let host = if endpoint.host.contains(':') {
        format!("[{}]", endpoint.host)
    } else {
        endpoint.host.clone()
    };
    let head = format!(
        "POST {}{path} HTTP/1.1\r\nHost: {host}:{}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        endpoint.path,
        endpoint.port,
        body.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(body))
        .map_err(|e| e.to_string())?;
    let mut status = String::new();
    BufReader::new(stream.take(1024))
        .read_line(&mut status)
        .map_err(|e| format!("no answer after {:?}: {e}", began.elapsed()))?;
    match status.split_whitespace().nth(1) {
        Some(code) if code.starts_with('2') => Ok(()),
        _ => Err(format!("it answered {:?}", status.trim_end())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::TcpListener;

    #[test]
    fn a_collector_that_refuses_is_an_error_and_a_2xx_is_not() {
        let answer = |status: &'static str| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/base", l.local_addr().unwrap());
            let t = std::thread::spawn(move || {
                let (mut s, _) = l.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let (mut first, mut line) = (String::new(), String::new());
                r.read_line(&mut first).unwrap();
                while r.read_line(&mut line).unwrap() > 0 && !line.ends_with("\r\n\r\n") {}
                let mut body = [0; 2];
                r.read_exact(&mut body).unwrap();
                write!(s, "HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n").unwrap();
                first
            });
            let got = post(&OtlpEndpoint::parse(&url).unwrap(), "/v1/traces", b"{}");
            assert_eq!(t.join().unwrap(), "POST /base/v1/traces HTTP/1.1\r\n");
            got
        };
        assert_eq!(answer("202 Accepted"), Ok(()));
        assert!(answer("503 Unavailable").unwrap_err().contains("503"));
    }

    #[test]
    fn slot_gauges_count_used_limit_and_waiting_requests() {
        let snap = json!({
            "resources": [{"name": "compile", "limit": 6, "used": 4}],
            "waiting": [{"uses": {"compile": 2}}, {"uses": {"llm:claude": 1}}],
        });
        let values: Vec<_> = slots(&snap, 9)
            .iter()
            .map(|m| match &m.points[..] {
                [Point::Gauge { value, .. }] => (m.name, *value),
                other => panic!("one gauge each, got {other:?}"),
            })
            .collect();
        assert_eq!(
            values,
            [
                ("mason.slots.used", 4),
                ("mason.slots.limit", 6),
                ("mason.slots.waiting", 1)
            ]
        );
    }
}
