#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1356 exit test: a project's `max_in_flight` holds admission ("at the in-flight cap (N)",
# urgent included), it is a catalogue setting, and a stuck oldest task raises an alert.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'in_flight_hold' crates/daemon/src/daemon.rs
grep -q 'at the in-flight cap' crates/daemon/src/inflight.rs
grep -q '"max_in_flight"' crates/daemon/src/projsettings.rs
grep -q 'stuck_alerts' crates/daemon/src/holds.rs
cargo test -p mason-daemon --lib inflight::tests:: -- --quiet
echo "s1356 passed"
