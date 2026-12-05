#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1634 exit test: a credits account is held when its reported costs reach the amount, and
# released when the next cycle date passes (injected clock, no network); the session uses the
# API key and never the OAuth token; the credit-balance error is its own outcome.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^# Stage 1634' docs/stages/s1634.md
cargo test -q -p mason-daemon --test it credits_account::
cargo test -q -p mason-daemon --lib credit_cycles_start_on_the_cycle_day
cargo test -q -p mason-adapters --lib credit
echo "OK s1634"
