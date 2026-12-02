#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1561 exit test: with json_union set, one batch lands two tasks that add different keys to one catalogue.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1561.md
cargo test -q -p mason-landing --test batch json_union_lands_two_tasks_adding_different_keys
echo "OK s1561"
