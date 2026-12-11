#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2321 exit test: s158 is cargo-only and push_auth waits are bounded.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
bash scripts/cargo-only.sh valid scripts/exit/s158.sh
[ -z "$(bash scripts/cargo-only.sh problems scripts/exit/s158.sh)" ]
! grep -q 'wait_for(' crates/daemon/tests/it/push_auth.rs
grep -q 'wait_for_exact' crates/daemon/tests/it/push_auth.rs
echo "s2321 passed"
