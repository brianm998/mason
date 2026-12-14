#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2541 exit test: the approved issue text is pinned; outside edits and closes after
# approval go to the owner.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
# (CI sets MASON_TESTS_ALREADY_RAN after `cargo test --workspace`.)
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -p mason-daemon --test it tracker_pin
echo "s2541 OK"
