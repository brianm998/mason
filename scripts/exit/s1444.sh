#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1444 exit test: the landing view of batch #1010's shape (six members, cargo-workspace on
# GitHub, 19 min in verifying, a mixed verifying history) names the running suite and its place,
# shows no usual time and is not stuck; with no progress for 45 min it is stuck and says what it
# saw last. A GitHub poll names the job's step and heartbeats the members.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- views::batch_state_tests::batch_1010_on_github batch_progress::tests remote::tests::every_answered_poll
echo "s1444 passed"
