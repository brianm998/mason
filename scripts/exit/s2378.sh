#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2378 exit test: run_check resolves `tests` filters before queueing. The daemon's unit and `it`
# tests run the behaviour; this fails if the resolver, its call site or its tests go missing.
set -euo pipefail
cd "$(dirname "$0")/../.."

f=crates/daemon/src/filtercheck.rs
for t in a_known_name_goes_to_cargo an_exit_script_id_is_never_a_cargo_filter \
         a_typo_is_unknown_with_the_nearest_name mixed_filters_keep_what_matches_and_name_the_rest; do
    grep -q "fn $t()" "$f" || { echo "missing unit test $t"; exit 1; }
done
grep -q 'filtercheck::resolve' crates/daemon/src/jobs.rs
test -f crates/daemon/src/filtercheck.rs
grep -Fxq 'include!(concat!(env!("OUT_DIR"), "/daemon_mods.rs"));' crates/daemon/src/lib.rs
grep -Fxq 'daemon_mods!();' crates/daemon/src/lib.rs
grep -Fxq 'mason_it_modules::it_modules!();' crates/daemon/tests/it/main.rs
grep -q 'fn a_filter_that_names_no_test_never_starts_the_filtered_run()' crates/daemon/tests/it/check_filters.rs
echo "s2378 ok"
