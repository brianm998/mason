#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1361 exit test: the superseding and runner-time unit tests pass.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --lib superseded_check_tests
echo "s1361 passed"
