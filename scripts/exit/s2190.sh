#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2190 exit test: newproject_steps is gated to Unix.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^#!\[cfg(unix)\]' crates/daemon/tests/it/newproject_steps.rs
cargo test -q -p mason-daemon --test it newproject_steps
echo "OK s2190"
