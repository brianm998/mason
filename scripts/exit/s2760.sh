#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2760 exit test (#2775): a red batch whose green half landed early still gets the narrowed
# re-check after the split, when the base moved only by that batch's own landings.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- split_delta_after_early_land::
grep -q 'fn base_moved_only_by_early' crates/daemon/src/landing.rs
grep -q 'the base moved only by' crates/daemon/src/landing.rs
echo "s2760 OK"
