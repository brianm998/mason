#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2749: client-only tasks land in batches of their own (lane tests of the landing crate, and
# the daemon's two-batch integration test).
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-landing lane
cargo test -q -p mason-daemon --test it landing_client_lane
cargo test -q -p mason-daemon --lib lane
echo "OK s2749"
