#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2115 exit test: mason-mcp against a controller that accepts a submission, drops the
# connection before replying and comes back: one acceptance reaches the agent and the
# controller records one submission. The takeover wait runs on an injected clock.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-adapters --bin mason-mcp
echo "s2115 passed"
