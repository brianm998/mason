#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2767: two branches that each add a census row fold clean under one header; census.tsv is
# listed under [resolve] sorted_rows in the landing definition.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^sorted_rows *= *\["docs/exit-scripts/census.tsv"\]' .mason/landing.toml \
  || { echo "FAIL: census.tsv not under sorted_rows"; exit 1; }
cargo test -q -p mason-landing --lib -- resolve::tests::the_same_census_key_keeps_one_row_the_tasks # guard-ok: fixed filter
cargo test -q -p mason-landing --lib -- resolve::tests::census_rows_from_two_branches_merge_under_one_header # guard-ok: fixed filter
echo "s2767 OK"
