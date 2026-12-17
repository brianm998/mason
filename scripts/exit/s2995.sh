#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2995 exit test (#2659): a batch whose conflict resolver never finishes is "stuck in merging"
# on the landing page, with the resolver's detail, and a `landing-stuck` alert is raised once.
# The clock is driven through the views' `now` (no sleeping), and `mason landing` prints the
# stuck line and the time in the step against its usual time (the CLI's own tests read the
# daemon's JSON shape).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

cargo test -q -p mason-daemon --test it landing_stuck::
cargo test -q -p mason-daemon --lib landing_stuck::
cargo test -q -p mason-pipeline --bin mason stuck_step
echo "OK s2995"
