#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2545 exit test: the exit-script census lists every script once with a valid class, the plan
# names a follow-up for each class, and the classifier passes its self-test on six fixtures.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it exit_census::
python3 -I docs/exit-scripts/exit-census.py --self-test
echo "s2545 OK"
