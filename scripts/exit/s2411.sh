#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2411 exit test: known-red as an expiring debt matched by error is in place (the behaviour is
# tested by crates/daemon/tests/it/known_red_debt.rs and the crates' unit tests).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2411.md
grep -q 'known_red_max' .mason/landing.toml
grep -q 'known_red_max' crates/landing/src/config.rs
grep -q 'first_error' crates/store/src/migrations.rs
grep -q 'known_red_ceiling' crates/daemon/src/views.rs
grep -q 'known_red = 14' schemas/mason.proto
test -f crates/daemon/tests/it/known_red_debt.rs
grep -Fxq 'mason_it_modules::it_modules!();' crates/daemon/tests/it/main.rs
echo "OK s2411"
