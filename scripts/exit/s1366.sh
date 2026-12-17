#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1366 exit test: the dropped-line audit e2e expects the submit refusal, not a landing send-back.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --test it a_resolution_that_took_its_own_side -- --quiet
echo "s1366 passed"
