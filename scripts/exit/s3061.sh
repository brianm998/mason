#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s3061 exit test: the test-selection files are protected by exact path, exist, and a diff
# touching one is not clean.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- --exact protect::tests::test_selection_files_are_protected_by_exact_path
cargo test -q -p mason-daemon --lib -- --exact protect::tests::every_test_selection_entry_names_an_existing_file
cargo test -q -p mason-daemon --lib -- --exact protect::tests::a_diff_touching_affected_rs_is_not_clean
echo "s3061 OK"
