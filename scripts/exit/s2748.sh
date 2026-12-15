#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2748: a mixed red batch keeps the base-red and culprit verdicts in mason landing.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2748.md
cargo test -q -p mason-daemon --test it landing_red_tests::
echo "OK s2748"
