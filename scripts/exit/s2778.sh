#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2778: a weakening waiver covers the findings it listed, not the head.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2778.md
cargo test -p mason-daemon --test it a_waiver_survives_moved_lines_and_refuses_a_further_removal
echo "OK s2778"
