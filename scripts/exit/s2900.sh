#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2900 exit test: every file a cargo test reads maps to cargo-workspace in [impact].
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-pipeline definition:: -- --exact definition::tests::every_file_a_cargo_test_reads_maps_to_cargo_workspace definition::tests::the_scan_resolves_includes_and_manifest_joins_and_skips_throwaway_repos definition::tests::the_paths_that_ran_everything_are_now_mapped definition::tests::no_tracked_file_but_the_definition_is_unmapped
echo "s2900 passed"
