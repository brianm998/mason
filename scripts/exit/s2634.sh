#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2634 exit test: the state tool shows a step's wait and whether a restart would be refused.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- state_shows_wait::
echo "s2634 passed"
