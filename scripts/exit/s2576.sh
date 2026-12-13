#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2576 exit test: a weakening question re-asked after the waiver went stale reaches the owner.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
bash scripts/check-exit-guards.sh
grep -q '^Summary: ' docs/stages/s2576.md
cargo test -q -p mason-daemon --test it -- weakening_reask
cargo test -q -p mason-daemon --test it -- reask_hold
echo "s2576 OK"
