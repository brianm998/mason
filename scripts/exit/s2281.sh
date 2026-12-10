#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2281 exit test (task #2236): a landing batch of client files plus its own new stage, decision
# and exit files runs no cargo suite (decision 2056).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2281.md
out=$(cargo test -q -p mason-daemon --test it landing_own_files_only 2>&1) || { echo "$out"; exit 1; }
echo "$out"
out=$(cargo test -p mason-daemon --test it landing_own_files_only 2>&1)
for t in a_client_only_batch_with_its_own_new_files_does_not_run_the_cargo_suite \
  an_edit_to_an_existing_doc_still_adds_the_smoke_set a_batch_touching_crates_is_unchanged; do
  echo "$out" | grep -q "$t.*ok" || { echo "$t missing from the run"; exit 1; }
done
echo "OK s2281"
