#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1541 exit test: a capped health proposal is held with its count (decision 1531).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1541.md
cargo test -q -p mason-daemon --test it a_health_proposal_refused_by_the_cap_is_held
echo "OK s1541"
