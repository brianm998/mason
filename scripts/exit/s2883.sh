#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2883 exit test: a changed plain private `use` line picks the tests of its own file; pub use,
# glob, `as _`, attributed use and `mod` lines keep the whole-package rule (decision 2636).
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- --exact covtext::tests::only_plain_private_use_changes_are_uses_only affected::tests::a_changed_plain_use_line_picks_the_tests_of_its_file affected::tests::pub_use_glob_and_as_underscore_still_run_the_package_whole affected::tests::a_use_change_in_a_file_the_map_does_not_know_runs_whole affected::tests::a_mod_line_in_lib_rs_runs_the_package_whole_with_its_dependents affected::tests::a_pub_use_swap_runs_the_package_whole_with_its_dependents
echo "s2883 passed"
