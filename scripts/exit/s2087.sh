#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2087 exit test: a recovery session lost to a restart is started again (task 2069).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it recovery_lost
# A bare `session` row is no longer final on its own: settled() asks whether it has ended.
grep -q 'session" => running || session_ended' crates/daemon/src/recovery.rs
echo "s2087 OK"
