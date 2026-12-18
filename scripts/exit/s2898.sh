#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2898 exit test: while a testing pause is on, a batch forms at the pause's batch size (not
# landing.toml's max_size), its note names the pause, and a due whole_every forces nothing; after
# the pause ends the file's rule applies again.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-store --test migration_lock
cargo test -q -p mason-daemon --test it -- testing_pause_batching
echo "s2898 ok"
