// SPDX-License-Identifier: GPL-3.0-or-later

//! The OTLP/JSON encoding (the HTTP bodies of `/v1/traces` and `/v1/metrics`). In this
//! encoding ids are hex text and 64-bit integers are decimal text.

use crate::spans::{Attr, Measure, Span};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// The bucket bounds of the duration histograms, in milliseconds.
pub const WAIT_BOUNDS_MS: [u64; 7] = [
    1_000, 10_000, 60_000, 300_000, 900_000, 3_600_000, 14_400_000,
];

fn nanos(ms: u64) -> String {
    ms.saturating_mul(1_000_000).to_string()
}

fn attr(key: &str, v: &Attr) -> Value {
    let value = match v {
        Attr::Text(s) => json!({"stringValue": s}),
        Attr::Int(n) => json!({"intValue": n.to_string()}),
    };
    json!({"key": key, "value": value})
}

fn attrs(list: &[(&str, Attr)]) -> Vec<Value> {
    list.iter().map(|(k, v)| attr(k, v)).collect()
}

fn resource() -> Value {
    json!({"attributes": [attr("service.name", &Attr::text("mason"))]})
}

/// The body for `/v1/traces`.
pub fn encode_traces(spans: &[Span]) -> Value {
    let spans: Vec<Value> = spans
        .iter()
        .map(|s| {
            let mut v = json!({
                "traceId": s.trace.hex(),
                "spanId": s.id.hex(),
                "name": s.name,
                "kind": 1,
                "startTimeUnixNano": nanos(s.start_ms),
                "endTimeUnixNano": nanos(s.end_ms),
                "attributes": attrs(&s.attrs),
                "status": {"code": if s.error { 2 } else { 0 }},
            });
            if let Some(p) = s.parent {
                v["parentSpanId"] = json!(p.hex());
            }
            v
        })
        .collect();
    json!({"resourceSpans": [{
        "resource": resource(),
        "scopeSpans": [{"scope": {"name": "mason"}, "spans": spans}],
    }]})
}

/// One data point of a metric.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Point {
    Gauge {
        at_ms: u64,
        value: u64,
        attrs: Vec<(&'static str, Attr)>,
    },
    /// A delta histogram over the durations of one batch.
    Histogram {
        start_ms: u64,
        end_ms: u64,
        sum_ms: u64,
        /// One count per bound of [`WAIT_BOUNDS_MS`], and one above the last.
        buckets: Vec<u64>,
        attrs: Vec<(&'static str, Attr)>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metric {
    pub name: &'static str,
    pub unit: &'static str,
    pub points: Vec<Point>,
}

/// The durations as one histogram metric per name, one point per project and class.
pub fn histograms(measures: &[Measure]) -> Vec<Metric> {
    let mut groups: BTreeMap<(&'static str, &str, &str), Vec<&Measure>> = BTreeMap::new();
    for m in measures {
        groups
            .entry((m.metric, &m.project, &m.class))
            .or_default()
            .push(m);
    }
    let mut out: Vec<Metric> = Vec::new();
    for ((name, project, class), list) in groups {
        let mut buckets = vec![0; WAIT_BOUNDS_MS.len() + 1];
        let mut sum_ms = 0u64;
        for m in &list {
            let d = m.end_ms.saturating_sub(m.start_ms);
            sum_ms = sum_ms.saturating_add(d);
            let i = WAIT_BOUNDS_MS
                .iter()
                .position(|b| d <= *b)
                .unwrap_or(WAIT_BOUNDS_MS.len());
            buckets[i] += 1;
        }
        let mut attrs = vec![("mason.project", Attr::text(project))];
        if !class.is_empty() {
            attrs.push(("mason.wait.class", Attr::text(class)));
        }
        let point = Point::Histogram {
            start_ms: list.iter().map(|m| m.start_ms).min().unwrap_or(0),
            end_ms: list.iter().map(|m| m.end_ms).max().unwrap_or(0),
            sum_ms,
            buckets,
            attrs,
        };
        match out.last_mut().filter(|m| m.name == name) {
            Some(m) => m.points.push(point),
            None => out.push(Metric {
                name,
                unit: "ms",
                points: vec![point],
            }),
        }
    }
    out
}

/// The body for `/v1/metrics`. A metric's points are all of one kind.
pub fn encode_metrics(metrics: &[Metric]) -> Value {
    let metrics: Vec<Value> = metrics
        .iter()
        .filter(|m| !m.points.is_empty())
        .map(|m| {
            let mut histogram = false;
            let points: Vec<Value> = m
                .points
                .iter()
                .map(|p| match p {
                    Point::Gauge {
                        at_ms,
                        value,
                        attrs: a,
                    } => json!({
                        "timeUnixNano": nanos(*at_ms),
                        "asInt": value.to_string(),
                        "attributes": attrs(a),
                    }),
                    Point::Histogram {
                        start_ms,
                        end_ms,
                        sum_ms,
                        buckets,
                        attrs: a,
                    } => {
                        histogram = true;
                        json!({
                            "startTimeUnixNano": nanos(*start_ms),
                            "timeUnixNano": nanos(*end_ms),
                            "count": buckets.iter().sum::<u64>().to_string(),
                            "sum": *sum_ms as f64,
                            "bucketCounts": buckets.iter().map(u64::to_string).collect::<Vec<_>>(),
                            "explicitBounds": WAIT_BOUNDS_MS,
                            "attributes": attrs(a),
                        })
                    }
                })
                .collect();
            let mut v = json!({"name": m.name, "unit": m.unit});
            if histogram {
                // 1: delta.
                v["histogram"] = json!({"aggregationTemporality": 1, "dataPoints": points});
            } else {
                v["gauge"] = json!({"dataPoints": points});
            }
            v
        })
        .collect();
    json!({"resourceMetrics": [{
        "resource": resource(),
        "scopeMetrics": [{"scope": {"name": "mason"}, "metrics": metrics}],
    }]})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spans::{SpanId, TraceId};

    #[test]
    fn spans_are_encoded_as_otlp_json() {
        let span = Span {
            trace: TraceId([0xab; 16]),
            id: SpanId([1; 8]),
            parent: Some(SpanId([2; 8])),
            name: "step develop".into(),
            start_ms: 1,
            end_ms: 3,
            attrs: vec![("mason.task", Attr::Int(7))],
            error: true,
        };
        let v = encode_traces(&[span]);
        let s = &v["resourceSpans"][0]["scopeSpans"][0]["spans"][0];
        assert_eq!(s["traceId"], "ab".repeat(16));
        assert_eq!(s["parentSpanId"], "02".repeat(8));
        assert_eq!(s["startTimeUnixNano"], "1000000");
        assert_eq!(s["endTimeUnixNano"], "3000000");
        assert_eq!(s["attributes"][0]["value"]["intValue"], "7");
        assert_eq!(s["status"]["code"], 2);
        assert_eq!(
            v["resourceSpans"][0]["resource"]["attributes"][0]["value"]["stringValue"],
            "mason"
        );
    }

    #[test]
    fn durations_make_delta_histograms_and_gauges_stay_gauges() {
        let m = |class: &str, ms: u64| Measure {
            metric: "mason.wait.duration",
            project: "p".into(),
            class: class.into(),
            start_ms: 100,
            end_ms: 100 + ms,
        };
        let mut metrics = histograms(&[m("a", 500), m("a", 20_000), m("b", 99_999_999)]);
        assert_eq!(metrics.len(), 1);
        assert_eq!(metrics[0].points.len(), 2);
        metrics.push(Metric {
            name: "mason.slots.used",
            unit: "{slot}",
            points: vec![Point::Gauge {
                at_ms: 5,
                value: 3,
                attrs: vec![("mason.resource", Attr::text("compile"))],
            }],
        });
        let v = encode_metrics(&metrics);
        let list = &v["resourceMetrics"][0]["scopeMetrics"][0]["metrics"];
        let h = &list[0]["histogram"];
        assert_eq!(h["aggregationTemporality"], 1);
        assert_eq!(h["dataPoints"][0]["count"], "2");
        assert_eq!(h["dataPoints"][0]["sum"], 20_500.0);
        assert_eq!(h["dataPoints"][0]["bucketCounts"][0], "1");
        assert_eq!(h["dataPoints"][0]["bucketCounts"][2], "1");
        assert_eq!(h["dataPoints"][1]["bucketCounts"][7], "1");
        assert_eq!(list[1]["gauge"]["dataPoints"][0]["asInt"], "3");
    }
}
