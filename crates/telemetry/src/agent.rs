// SPDX-License-Identifier: GPL-3.0-or-later

//! The settings that turn on Claude Code's own OpenTelemetry export for one step's session.
//! The names were read out of the Claude Code 2.1.330 binary (decision 1407).

/// A value that may stand in `OTEL_RESOURCE_ATTRIBUTES`, which is a comma-separated list
/// without spaces.
fn plain(v: &str) -> String {
    v.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// The environment of a session whose telemetry goes to `endpoint` and joins the trace named by
/// `traceparent`. `attrs` become resource attributes of everything it exports, so its metrics
/// (which carry no trace context) can still be matched to the task and run.
///
/// Prompt, response and tool-detail logging (`OTEL_LOG_*`) are not set: they stay off.
pub fn claude_env(
    endpoint: &str,
    traceparent: &str,
    attrs: &[(&str, &str)],
) -> Vec<(String, String)> {
    let attrs: Vec<String> = attrs
        .iter()
        .map(|(k, v)| format!("{k}={}", plain(v)))
        .collect();
    [
        ("CLAUDE_CODE_ENABLE_TELEMETRY", "1".to_string()),
        // Tracing is behind this second switch.
        ("CLAUDE_CODE_ENHANCED_TELEMETRY_BETA", "1".to_string()),
        ("OTEL_TRACES_EXPORTER", "otlp".to_string()),
        ("OTEL_METRICS_EXPORTER", "otlp".to_string()),
        ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json".to_string()),
        ("OTEL_EXPORTER_OTLP_ENDPOINT", endpoint.to_string()),
        ("OTEL_RESOURCE_ATTRIBUTES", attrs.join(",")),
        ("TRACEPARENT", traceparent.to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_session_gets_the_endpoint_and_trace_and_no_content_logging() {
        let env = claude_env(
            "http://127.0.0.1:4318",
            "00-aa-bb-01",
            &[("mason.task", "7"), ("mason.step", "my step,x=1")],
        );
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("CLAUDE_CODE_ENABLE_TELEMETRY"), Some("1"));
        assert_eq!(
            get("OTEL_EXPORTER_OTLP_ENDPOINT"),
            Some("http://127.0.0.1:4318")
        );
        assert_eq!(get("TRACEPARENT"), Some("00-aa-bb-01"));
        assert_eq!(
            get("OTEL_RESOURCE_ATTRIBUTES"),
            Some("mason.task=7,mason.step=my_step_x_1")
        );
        assert!(env.iter().all(|(k, _)| !k.starts_with("OTEL_LOG")));
    }
}
