#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2119 exit test: triage settles cards before the owner (decision 1894).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --test it triage_settles
cargo test -q -p mason-daemon --lib decide
echo "OK s2119"
