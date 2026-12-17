#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2896 exit test: the state-change latency test checks delivery only (decision 2649).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --test it protocol::a_state_change_reaches_a_local_client_within_250_ms
echo "OK s2896"
