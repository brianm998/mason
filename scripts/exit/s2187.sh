#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 2187 exit test: a test daemon with the fake adapter, scripted through a local New Project
# to propose_tasks with three tasks; approving them files three queued tasks in the new project,
# the second and third waiting on the first, and cancels the proof task.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- newproject_tasks
cargo test -q -p mason-daemon --lib newproject_tasks
echo "s2187 OK"
