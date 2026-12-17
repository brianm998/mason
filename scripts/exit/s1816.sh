#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1816 exit test: a node job cut off at its limit with no failing test named is no result (decision 1806).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib a_cut_off_node_job_that_names_no_test_is_no_result
echo "OK s1816"
