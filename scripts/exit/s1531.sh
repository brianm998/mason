#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1531 exit test: base commits folded in by a conflict merge do not widen the next test step.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon since_split_leaves_base_only_paths_to_landing
echo "OK s1531"
