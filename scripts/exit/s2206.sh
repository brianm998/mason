#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2206 exit test: the New Project wizard end to end, both cases ran and passed.
set -euo pipefail
cd "$(dirname "$0")/../.."
out=$(cargo test -p mason-daemon --test it newproject_e2e 2>&1) || { echo "$out"; exit 1; }
echo "$out"
echo "$out" | grep -q "test newproject_e2e::a_project_from_nothing_goes_from_interview_to_a_running_first_task ... ok"
echo "$out" | grep -q "test newproject_e2e::a_fully_local_project_needs_no_setup_and_one_approved_task_is_filed ... ok"
echo "$out" | grep -q "2 passed"
echo "s2206 passed"
