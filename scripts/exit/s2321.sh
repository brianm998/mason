#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2321 exit test: s158, cargo-only, is deleted and recorded; push_auth waits are bounded.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ ! -e scripts/exit/s158.sh ]
grep -q '^s158\.sh	cargo test ' docs/exit-scripts/deleted-cargo-only.tsv
! grep -q 'wait_for(' crates/daemon/tests/it/push_auth.rs
grep -q 'wait_for_exact' crates/daemon/tests/it/push_auth.rs
echo "s2321 passed"
