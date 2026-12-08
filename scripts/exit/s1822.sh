#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1822 exit test: a node holds off new jobs under memory pressure or swap over its limit, and
# stops what a finished job left running. A job in a node's slot detaches a signed copy of a small
# binary; after the job it is gone and the status JSON counts one leftover; a swap reading over the
# limit (a test-only override) makes the node refuse, with the numbers.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- node_mem::tests memory_readings_refuse
cargo test -q -p mason-daemon --lib -- settings_travel_as_json
cargo test -q -p mason-daemon --test it -- node_leftovers
grep -q 'stop_leftovers' crates/daemon/src/node_run.rs
echo "s1822 OK"
