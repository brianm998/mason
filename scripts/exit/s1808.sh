#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage s1808 exit test: submit_health refuses proposal evidence that names no file.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib health_evidence_tests 2>&1 | tee /dev/stderr | grep -q 'test result: ok. 2 passed'
echo "s1808 OK"
