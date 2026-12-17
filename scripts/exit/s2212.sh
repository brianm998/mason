#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2212 exit test: a re-asked question holds the task for the owner after one acknowledgement.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --test it reask_hold
cargo test -q -p mason-daemon --lib reask_tests
echo "OK s2212"
