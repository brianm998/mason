#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1670 exit test (task 1713): the part of second-stage recovery that landed first.
#  1. A failure card about release records is not refused by topic alone; a real publish,
#     upload or credential question still is.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || { echo "OK s1670"; exit 0; }
cargo test -q -p mason-daemon --lib triageguard 2>&1 | grep -q 'test result: ok' \
  || { echo "FAILED: triageguard tests" >&2; exit 1; }
echo "OK s1670"
