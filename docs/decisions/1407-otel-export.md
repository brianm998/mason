# 1407: OpenTelemetry export is made from the event log, and agents export for themselves

Task 1388 asked for traces and metrics that tools outside MASON can read, and for token counts.

## What was decided

- **Off unless set.** `[telemetry] otlp_endpoint` in `daemon.toml`. Without it the daemon opens no
  connection and adds nothing to an agent's environment. The setting is read once, at start.
- **`http://` only, OTLP/JSON.** The daemon posts to `<endpoint>/v1/traces` and `/v1/metrics` with
  its own small HTTP client. No TLS and no headers: a collector on the same machine or a trusted
  network forwards to a hosted service and holds its keys. No new dependency tree.
- **The event log is the source and the queue.** A new crate, `mason-telemetry`, is pure: it replays
  the log through the reducer and returns finished spans. One daemon thread reads the log and sends.
  The reducer, engine and scheduler are unchanged, and nothing waits for the collector. A batch the
  collector does not take is dropped (one warning per run of failures).
- **A restart replays without resending.** Events already in the log at start only rebuild state, so
  a span that is still open is sent when it closes, with its real start. What closed while no
  daemon was running, or in the last read interval before one stopped, is not sent.
- **One trace per task; ids are hashes** of a seed (the log's first event time and the data
  directory) and the task, run or wait number. The daemon can therefore tell an agent its parent
  span before that span exists.
- **Span shape.** `task #N` from entering a step to landed, failed or canceled (a retry or revival
  opens another task span in the same trace); under it `step <name>` per step run; `wait <class>`
  under the step open when it began, else under the task span. A wait of a task that is not in a
  step has no parent. The wait's text is the attribute `mason.wait.on`, cut at 500 characters.
  Task titles and bodies are not exported.
- **Metrics.** `mason.wait.duration` and `mason.queue.duration` (delta histograms, ms, by project
  and wait class); `mason.slots.used`, `mason.slots.limit` and `mason.slots.waiting` (gauges by
  resource, every tenth read, about every 10 s).
- **Claude Code sessions** of a task's agent steps get `CLAUDE_CODE_ENABLE_TELEMETRY=1`,
  `CLAUDE_CODE_ENHANCED_TELEMETRY_BETA=1`, `OTEL_TRACES_EXPORTER=otlp`,
  `OTEL_METRICS_EXPORTER=otlp`, `OTEL_EXPORTER_OTLP_PROTOCOL=http/json`,
  `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_RESOURCE_ATTRIBUTES` (`mason.task`, `mason.run`,
  `mason.project`, `mason.step`) and `TRACEPARENT`. These replace the same names from the project's
  `agent_env`. `OTEL_LOG_*` (prompts, responses, tool details) are not set. Claude Code's tracing is
  a beta, and its own attributes can name the signed-in account: that data goes to the owner's
  collector.
- **The digest's tokens come from MASON's own record**, not from OpenTelemetry: `usage_runs` already
  holds each attempt's counts. `tokens_per_landed` is input plus output (cache reads and writes are
  not counted) of every attempt of the tasks landed in the window, divided by the number landed;
  `null` when none of them has a count. `tokens_tasks` says how many had one. So the line is filled
  with or without `[telemetry]`, and `scripts/exit/s22.sh` now expects a number where it expected
  "not recorded".

## Not verified

- The variable names and the reading of `TRACEPARENT` were checked only as strings in the installed
  Claude Code 2.1.330 binary (the code shows it takes `TRACEPARENT` as the parent of its
  `claude_code.interaction` span). No real session exported to a collector, so the join of tool
  spans and token metrics to the task's trace is not seen end to end.
- No real collector or hosted service (Datadog, Buildkite or other) received the data; the tests and
  the exit script use sinks that accept any JSON. The encoding follows the OTLP/JSON rules but was
  not validated against an OpenTelemetry Collector.

## Left out

- **Suite-run spans.** The log has no event for a suite run, and the recorded suite times name no
  task. A test step's span covers its suites.
- Sessions outside a task's steps (owner chat, health, triage, diagnosis, validation, prompt
  evaluation) and Codex sessions get no telemetry settings.
- The Swift and Kotlin monitors still print "Tokens per landed task: not recorded".

An older daemon refuses a `daemon.toml` that has `[telemetry]`, so remove the table before going
back to one.
