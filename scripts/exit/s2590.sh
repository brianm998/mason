#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2590 exit test: a suspect red alone asks the base alone (decision 2365).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2590.md
cargo test -q -p mason-daemon --test it -- --exact landing_cheap_ladder::the_task_the_failure_names_is_tried_alone_and_nothing_else_is_run
echo "OK s2590"
