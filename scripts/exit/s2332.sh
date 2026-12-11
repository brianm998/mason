#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2332 exit test: a 16% window and an 83% window (warn_at 0.8) come back as "ok" and "low".
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2332.md
cargo test -q -p mason-daemon --lib window_lines_carry_their_own_zone
cargo test -q -p mason-daemon --lib a_low_level_means_a_low_zone
echo "OK s2332"
