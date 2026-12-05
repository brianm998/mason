#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1646 exit test (#1669): `run_check` takes the names `build` and `unit`. A real daemon with the
# fake agent: a develop step calls `build`, then `unit`, then submits; each answers with a verdict
# and neither runs an exit-script suite or the `it` binary. A change under tests/it/ makes `unit`
# run those modules; an unknown name, and a project with no mapping, behave as before.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo test -q -p mason-daemon --test it -- run_check_kinds
cargo test -q -p mason-daemon --lib -- check_view_tests affected::tests::unit_picks
grep -q 'CHECK_NAMES' crates/daemon/src/jobs.rs
grep -q 'check = "build"' .mason/mason.toml
grep -q 'check = "unit"' .mason/mason.toml
bash scripts/check-spdx.sh >/dev/null
echo "s1646 OK"
