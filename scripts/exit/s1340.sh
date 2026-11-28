#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# A takeover waits for running checks and test-step suites, not just landing batches (#1329):
# a fake check holds the drain, status names it, and the takeover goes when the check ends.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it takeover_drain::
cargo test -q -p mason-daemon --lib livework::
