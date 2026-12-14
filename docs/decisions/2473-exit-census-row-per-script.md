<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2473: each exit script has its own census test name

Status: accepted (owner asked for it, 2026-12-13)

The cargo test `the_census_lists_every_script_once_with_a_valid_class` is one name for every script, so once develop is red on it the daemon excuses it at the merge base and a task that adds a script without a row passes. `scripts/check-exit-census.sh` prints one `exit_census_row::<script>` line per script, so only rows already missing at the base are excused. It runs as `[suite.exit-census]` and in the landing `lint` suite. `exit_census.rs` stays.
