#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1572 exit test: CI-watch attaches a second red of one run to the open ticket, and holds a
# long red whose job a task landed a fix for after the red.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --lib a_second_job_with_the_same_error_line -- --quiet
cargo test -p mason-daemon --lib gradle_dumps_differing_only_in_pids -- --quiet
cargo test -p mason-core --lib a_job_a_task_landed_for_after_the_red -- --quiet
echo "s1572 passed"
