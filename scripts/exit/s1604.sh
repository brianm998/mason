#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1604 exit test (#1601): during a drain for a long check a short batch may start, a long one
# may not, and a project with a running batch starts nothing; the takeover still waits.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^Summary: ' docs/stages/s1604.md
cargo test -q -p mason-daemon drainfill
echo "OK s1604"
