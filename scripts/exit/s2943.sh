#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2943 exit test: the code tier manifest, its parser, `mason tiers why` and the report line.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-definition --lib -- --exact code_tiers::tests::first_matching_rule_wins code_tiers::tests::a_function_entry_wins_over_the_file_rule code_tiers::tests::an_unmatched_path_is_c2 code_tiers::tests::star_in_a_function_name code_tiers::tests::parse_errors
cargo test -q -p mason-pipeline --bin mason -- --exact tiers::tests::tiers_why_names_the_rule_and_reason tiers::tests::tiers_why_without_a_rule_is_c2
cargo test -q -p mason-daemon --test it -- --exact code_tiers::every_path_of_the_tiers_file_names_something_tracked code_tiers::every_protected_path_is_c0 code_tiers::every_tier_has_rust_files code_tiers::the_report_counts_picked_tests_by_tier
echo "OK s2943"
