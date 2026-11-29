#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1368 exit test: a wait names its blocker once (decision 1358).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1368.md
cargo test -q -p mason-scheduler --test properties a_request_behind_a_paused_one_names_it_and_the_reason_not_a_holder
echo "OK s1368"
