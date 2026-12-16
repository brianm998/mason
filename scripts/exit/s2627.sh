#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2627 exit test: the task budget is enforced in the token sink (task 2416).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --test it token_sink_budget
echo "OK s2627"
