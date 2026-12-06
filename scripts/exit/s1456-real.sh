#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1456 (task 1385): a red first batch re-parents the second, with real git fetches and pushes to
# a bare remote on this disk. Prints the run's output. It does not use a hosted remote.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --test it -- --nocapture landing::red_first_batch_cancels_and_rebuilds_the_second
echo "RESULT s1456-real: a red first batch re-parented the second"
