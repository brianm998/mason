#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2112 exit test: doctor prints the intake line and the shared-tracker warning; setup writes the keys.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2112.md
grep -q '^## Intake' docs/self-hosting.md
cargo test -q -p mason-pipeline the_tracker_line_carries_the_intake_counts
cargo test -q -p mason-onboard a_shared_tracker_writes_require_label
echo "OK s2112"
