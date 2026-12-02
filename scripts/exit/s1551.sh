#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1551 exit test: a red batch asks the base first and settles it in one call.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || exit 0
cargo test -q -p mason-landing --lib plan::tests 2>&1 | tail -5 | grep -q 'test result: ok'
echo "s1551 OK"
