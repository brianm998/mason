#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1344 exit test: a long name-filtered narrowed run is split across runners (decision 1334).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib a_filtered_pick_splits_only_when_its_recorded_time_is_over_the_threshold
cargo test -q -p mason-daemon --lib the_upper_estimate_ignores_name_filters
echo "OK s1344"
