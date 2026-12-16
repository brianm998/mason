#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2122 exit test: landing proves blame before it sends tasks back (decision 1897).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-landing judge::
cargo test -q -p mason-landing llm_blame
cargo test -q -p mason-daemon --test it landing_blame_proof
echo "OK s2122"
