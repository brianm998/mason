#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2124 exit test: the crate tests that s06 used to run after its landing check
# (crash-injection harness, reconcile sweep, end-to-end tests, replay, git and landing).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
# (CI sets MASON_TESTS_ALREADY_RAN after `cargo test --workspace`.)
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -p mason-landing -p mason-daemon -p mason-pipeline
echo "s2124 OK"
