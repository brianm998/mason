#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2415 exit test: the blame ladder asks the base before it blames a suspect.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'pub fn pin_early_checked' crates/landing/src/plan.rs
grep -q 'pub fn pin_single' crates/landing/src/plan.rs
grep -q 'plan::pin_single' crates/daemon/src/landing.rs
test -f crates/daemon/tests/it/ladder_base_first.rs
grep -Fxq 'mason_it_modules::it_modules!();' crates/daemon/tests/it/main.rs
test -f docs/decisions/2190-base-first-ladder.md
echo "OK s2415"
