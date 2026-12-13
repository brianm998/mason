#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2539 exit test: pairing misses are counted per source with backoff, the listeners cap
# connections, and the pair-request banner names the source (decision 2314).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2539.md
cargo test -q -p mason-core access::
cargo test -q -p mason-daemon --lib conn_limits::
cargo test -q -p mason-daemon --lib pair_request::
cargo test -q -p mason-daemon --test it pair_backoff
echo "OK s2539"
