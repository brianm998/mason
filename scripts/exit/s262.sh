#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s262 exit test: a check ranks by its task's start, not by how far along it is (#1273).
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- a_check_ranks_by_its_tasks_start_not_by_how_far_along_the_task_is
echo "s262 OK"
