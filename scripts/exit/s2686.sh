#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2686 exit test: a run that could not reach the network is never recorded as known red, never
# files a fix task or a storm task, and its base run gives no answer (decision 2461).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^# s2686' docs/stages/s2686.md
cargo test -q -p mason-daemon --lib net::
cargo test -q -p mason-daemon --test it known_red_network::
echo "OK s2686"
