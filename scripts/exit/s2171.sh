#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2171 exit test: reload sees edits inside [schedule.*] and runs the new command (#2136).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2171.md
cargo test -q -p mason-daemon --lib changed_keys_sees_edits_inside_sub_tables
cargo test -q -p mason-daemon --test it an_edit_inside_a_schedule_table_is_reloaded_and_the_next_run_uses_it
echo "OK s2171"
