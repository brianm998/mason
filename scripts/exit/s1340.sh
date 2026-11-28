#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# A takeover waits for running checks and test-step suites, not just landing batches (#1329):
# a fake check holds the drain, status names it, and the takeover goes when the check ends.
# One world test only: every drain test builds a world, and the whole file ran over the 900 s
# limit of an exit script on a busy machine (the others run in the test step).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it takeover_drain::a_takeover_waits_for_a_running_check_and_status_names_it
cargo test -q -p mason-daemon --lib livework::
