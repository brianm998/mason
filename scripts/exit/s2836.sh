#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 2836 exit test: a new project's first milestone landing raises one project_ready alert
# (with the How to try it text), a restart does not raise it again, and the routing sends it to
# the monitor and speech by default.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- newproject_ready
cargo test -q -p mason-daemon --lib newproject_ready
cargo test -q -p mason-core project_ready
echo "s2836 OK"
