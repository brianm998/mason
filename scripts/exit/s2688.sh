#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2688 exit test: a landing batch cut off at its limit runs again only the test executables that
# did not finish, names the likely hang and sets it apart, and a shard whose runner was lost
# reruns alone (decision 2463).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^# s2688' docs/stages/s2688.md
cargo test -q -p mason-daemon --lib cutrerun::
cargo test -q -p mason-daemon --lib remote::
cargo test -q -p mason-daemon --lib suites::narrow::narrowed_shard_tests::the_rerun_of_a_cut_off_pick
cargo test -q -p mason-daemon --test it landing_cutoff_rerun::
cargo test -q -p mason-daemon --test it landing_cutoff_not_green::
cargo test -q -p mason-daemon --test it landing_timeout::
echo "OK s2688"
