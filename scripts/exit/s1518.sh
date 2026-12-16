#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1518 exit test (#1524): an agent whose check is queued behind a full runner pool is described
# by suite, queue and place in line, and never as "here"; one queued for a node, one running on
# GitHub, one running here and one queued for its LLM session each read right. Built from
# injected facts (no daemon, no GitHub), and the CLI's agent count and both monitors' summaries
# agree.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- agentwait::tests
cargo test -q -p mason-pipeline --bin mason -- agents_and_github_lines
grep -q 'agent_wait_with' crates/daemon/src/http/tasks.rs
grep -q 'agent_wait' crates/cli/src/main.rs
grep -q 'string summary = 21' schemas/mason.proto
grep -q 'queued for a check' clients/swift/Sources/MonitorCore/ActiveSummary.swift
grep -q 'queued for a check' clients/compose/core/src/main/kotlin/mason/monitor/ActiveSummary.kt
echo "s1518 OK"
