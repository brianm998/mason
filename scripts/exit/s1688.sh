#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1688 exit test: a start through a loader that predates the bundle runs the bundle's masond,
# and `codesign --verify --strict` passes on it (macOS only; the tests are empty elsewhere).
set -euo pipefail
cd "$(dirname "$0")/../.."

# The daemon tests are `#![cfg(target_os = "macos")]`: elsewhere the module is empty and a cargo
# test line that runs no test is red (decision 2657), so they run on macOS only.
if [ "$(uname)" = Darwin ]; then
  cargo test -q -p mason-daemon --test it -- --exact bundle_relaunch::a_start_from_the_runtime_path_moves_into_the_bundle
  cargo test -q -p mason-daemon --test it -- --exact bundle_relaunch::without_a_bundle_nothing_moves_and_no_finding_is_raised
  cargo test -q -p mason-daemon --test it -- --exact bundle_relaunch::a_runtime_that_cannot_be_installed_stays_where_it_is
  cargo test -q -p mason-daemon --test it -- --exact bundle_relaunch::a_runtime_started_through_the_old_loader_that_keeps_crashing_still_rolls_back
fi
cargo test -q -p mason-core --lib running_outside_the_bundle
echo "OK s1688"
