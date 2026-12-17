#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2614 exit test: world snapshots. Narrowed refresh equals the full walk; a start with a
# snapshot replays only the tail; a snapshot with another reducer hash is ignored; a real
# daemon restarted after the log passed the snapshot interval replays only the tail.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-engine --test refresh_equivalence
cargo test -q -p mason-store --test snapshot
cargo test -q -p mason-store --test migration_lock
cargo test -q -p mason-daemon --test it -- store_snapshot
echo "s2614 ok"
