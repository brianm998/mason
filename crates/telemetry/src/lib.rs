// SPDX-License-Identifier: GPL-3.0-or-later

//! OpenTelemetry data made from the MASON event log: a span per task, step and wait, the
//! metric points, their OTLP/JSON encoding, and the settings an agent session needs so its own
//! telemetry joins the task's trace (s1417).
//!
//! Pure: no IO, no clock, no randomness, no threads. The daemon reads the log, calls
//! [`SpanBuilder::feed`] and sends what comes back. Every id is a hash of the daemon's seed and
//! recorded numbers, so replaying the log after a restart gives the same ids.

mod agent;
mod otlp;
mod spans;

pub use agent::claude_env;
pub use otlp::{encode_metrics, encode_traces, histograms, Metric, Point, WAIT_BOUNDS_MS};
pub use spans::{Attr, Fed, Ids, Measure, Span, SpanBuilder, SpanId, TraceId};
