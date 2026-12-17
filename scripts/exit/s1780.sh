#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1780 exit test (decision 1770): a test step's base check.
#  1. An exit-scripts red made only of `not run` results plans no base run.
#  2. A red with two real failures beside not-run ones plans a run whose MASON_EXIT_ONLY names just
#     those two scripts (the step's own list replaced), and a name that is no script id plans none
#     rather than the runner's whole selection.
#  3. One base run for each (project, base, command): other keys do not wait, the same key waits and
#     shares; a waiter that left testing gives up.
#  4. A real daemon with a red whose base run sleeps: canceling the task ends that run.
#  5. An out-of-time run is remembered for its key.
# Outcomes only, no timing assertions.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it base_check_narrow:: -- --test-threads=2
cargo test -q -p mason-daemon --lib basecheck::
echo "s1780 OK"
