#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# A takeover waits for running checks and test-step suites, not just landing batches (#1329).
# Fast tests only: the registry and the wording of the wait. The drain itself, with a fake check
# held in a world (takeover_drain::a_takeover_waits_for_a_running_check_and_status_names_it and
# its siblings), builds a world per test and took 277 s on a busy node, too long for the 900 s
# an exit script gets with its build; the test step runs those.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib livework::
cargo test -q -p mason-daemon --lib a_waiting_update_names_the_running_checks_and_what_update_now_drops
