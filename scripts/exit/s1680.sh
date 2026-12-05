#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1680 exit test: a task in landing leaves room under `max_in_flight`, and the cap raises an
# alert while it holds queued work beside free runners and clears when raised.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'takes_slot' crates/daemon/src/inflight.rs
grep -q 'cap_alerts' crates/daemon/src/holds.rs
cargo test -p mason-daemon --lib inflight::tests:: -- --quiet
cargo test -p mason-daemon --test it inflight_cap:: -- --quiet
echo "s1680 passed"
