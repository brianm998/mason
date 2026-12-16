#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The red ladder reruns only the test binaries that held the failing tests (cargo_targets::binaries_of)
# and blames a test's one author without a search (blame_author, the blame-by-author rung).
# mason: cargo-only
cargo test -q -p mason-daemon --lib -- --exact cargo_targets::tests::the_binaries_that_held_the_failing_tests_are_all_that_rerun cargo_targets::tests::a_hint_with_a_suffix_names_its_binary_too cargo_targets::tests::what_cannot_be_narrowed_exactly_runs_whole cargo_targets::tests::a_package_less_hint_keeps_the_workspace_flag
cargo test -q -p mason-daemon --lib -- --exact blame_author::tests::a_function_is_defined_by_its_whole_name blame_author::tests::a_diff_is_read_per_rust_file blame_author::tests::module_paths_follow_cargos_layout blame_author::tests::a_test_one_member_adds_is_that_members blame_author::tests::a_test_the_base_already_has_is_nobodys blame_author::tests::two_members_on_one_test_are_nobodys blame_author::tests::every_failing_test_needs_an_author blame_author::tests::tests_of_two_members_go_to_each
cargo test -q -p mason-landing -- --exact config::tests::blame_by_author_is_a_rung_that_may_come_before_fix
