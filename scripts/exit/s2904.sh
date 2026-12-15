#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2904 exit test: files a test reads or includes (compile-time inputs, cross-crate .rs, docs,
# exit scripts) select that test when the coverage map records them (task #2859).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib -- --exact covmap::tests::dep_paths_are_normalised_against_the_crate_directory affected::tests::an_included_toml_listed_in_inputs_runs_that_binary_whole affected::tests::a_changed_rs_in_another_binarys_inputs_runs_it_whole affected::tests::a_doc_or_exit_script_that_a_test_reads_picks_it_and_others_pick_nothing affected::tests::without_a_map_docs_are_still_read_by_no_test
