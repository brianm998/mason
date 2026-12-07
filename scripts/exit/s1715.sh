#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# A dispatched GitHub run holds its runner units in the broker until its record ends (s1715).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib reconcile_adopts
cargo test -q -p mason-daemon --lib a_grant_
cargo test -q -p mason-daemon --lib an_adopted_out_run
cargo test -q -p mason-daemon --test it dispatched_units::
