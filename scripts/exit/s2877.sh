#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2877 exit test: the landing worlds that are not about batching size their batch to the tasks
# their test files, so none waits out its window.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- --exact landing_world_sizes::the_ci_mode_worlds_size_their_batch_to_the_tasks_the_test_files landing_world_sizes::the_red_ladder_and_lint_worlds_size_their_batch_to_the_tasks_the_test_files landing_world_sizes::the_ladder_and_diagnosis_ci_worlds_size_their_batch_to_the_tasks_the_test_files
echo "s2877 passed"
