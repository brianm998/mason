#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2894 exit test: .mason/mason.toml passes validation, a blank-line pass_regex is refused, and
# lint's pass_regex judges a clean run green.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-definition --test testing_tables -- --exact masons_own_definition_has_the_rust_edit_check
cargo test -q -p mason-definition --test testing_tables -- --exact a_pass_regex_that_matches_a_blank_line_is_refused
cargo test -q -p mason-definition --test testing_tables -- --exact lints_pass_regex_judges_a_clean_run_green
echo "OK s2894"
