#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1735 exit test: with the weekly self-task cap spent, a blocking agent filing is proposed, not held.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1735.md
cargo test -q -p mason-daemon --test it a_blocking_filing_the_weekly_cap_refuses_is_proposed_and_a_normal_one_is_held
echo "OK s1735"
