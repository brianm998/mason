#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2730 exit test: a per-project digest leaves out another project's triage rows, flakes,
# challenge and shadow-routing figures and debt rows.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2730.md
cargo test -q -p mason-daemon --test it -- a_projects_digest_leaves_out_other_projects
echo "s2730 passed"
