#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1417 exit test: OpenTelemetry export.
#   (a) the new crate stays pure, and its span tree, ids and OTLP/JSON encoding hold;
#   (b) `[telemetry]` is read strictly, off by default;
#   (c) a scripted task exports one trace to a fake collector and its agent joins it; without an
#       endpoint no setting reaches the agent; the digest counts the stored tokens.
# Outcomes only, no timing assertions.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1417.md
bash scripts/check-pure.sh crates/telemetry/src
cargo test -q -p mason-telemetry
cargo test -q -p mason-daemon --lib telemetry
cargo test -q -p mason-daemon --test it telemetry::
echo "OK s1417"
