#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2312 exit test (#2262): after a red batch is split and the culprit parked, the round that
# verifies the rest re-checks only the parked tasks' pick plus the red tests, under a distinct
# `split-delta|` key; a moved base or an unfinished red round gets the whole narrowed pick.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- landing_split_recheck::
grep -q '"split-delta|' crates/daemon/src/landing.rs
grep -q 'fn verify_split_delta' crates/daemon/src/landing.rs
grep -q 'pub fn narrow_for_split_delta' crates/daemon/src/suites.rs
echo "s2312 OK"
