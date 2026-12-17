#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1803 exit test: a scratch daemon with `update.toml` whose gap is 2 h has just taken over;
# two urgent targets filed inside the gap wait ("the gap: last takeover ...") and cause one
# takeover, to the newer target, once nothing is left to interrupt.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- update_plan::
cargo test -q -p mason-daemon --test it -- update_gap::two_urgent_targets_inside_the_gap_cause_one_takeover
echo "s1803: ok"
