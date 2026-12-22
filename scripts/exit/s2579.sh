#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2579 exit test: the nightly-red admission hold of decision 2354 is gone (decision 3467): a red
# full test admits, and what still holds or gates does.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --test it red_full_test_admits
echo "OK s2579"
