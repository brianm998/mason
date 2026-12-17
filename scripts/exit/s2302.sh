#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2302 exit test: a landing held by a pause is not requeued; the test waits for the pause to
# show as the landing's wait before it asks the guard.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- owner_wait::a_landing_attempt_held_by_a_pause
echo "s2302 OK"
