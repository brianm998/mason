#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2966 exit test: doc tests run only in the packages of .mason/doc-test-packages.txt (decision 2718).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --test it -- --exact doc_test_packages::doc_test_package_list_matches_the_sources
cargo test -q -p mason-daemon --test it -- --exact doc_test_packages::fence_rules_match_rustdoc
python3 -I scripts/tests/test_shard_doc_packages.py
echo "OK s2966"
