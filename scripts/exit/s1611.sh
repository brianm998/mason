#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1611 exit test: a land step queued to land is not a silent host (decision 1601).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1611.md
cargo test -q -p mason-core a_land_step_queued_to_land_is_not_a_silent_host
echo "OK s1611"
