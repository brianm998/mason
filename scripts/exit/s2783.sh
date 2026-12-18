#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 2783 exit test: after a design-mode Create a fresh newproject_plan session files the plan
# with file_plan; the filed tasks carry their milestones (stored, durable, readable by project)
# and the proof task is canceled; a failed plan can be retried; skeleton mode opens no session.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- newproject_plan
cargo test -q -p mason-daemon --lib newproject_plan
echo "s2783 OK"
