#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2064 exit test: the landing view says when a masond update drain holds the queues.
set -uo pipefail
cd "$(dirname "$0")/../.."
cargo fmt --all --check || { echo "s2064: not fmt clean"; exit 1; }
cargo test -q -p mason-daemon --test it landing_drain_line || exit 1
echo "s2064: ok"
