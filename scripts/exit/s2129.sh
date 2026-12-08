#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2129 exit test: the Intake page's daemon side and its Swift grouping.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'IntakeRefine refine = 34' schemas/mason.proto
cargo test -q -p mason-daemon --test it the_intake_page_reads_candidates
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter Intake
fi
echo "s2129 OK"
