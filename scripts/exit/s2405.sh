#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2405 exit test: a build refuses a database from a newer schema, and a rollback never lands on
# a runtime that cannot read the database: the store, codec and decide unit tests, and a real
# masond restarted until it settles (restored from the takeover backup, or nothing runs).
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-store --lib -- codec::tests
cargo test -q -p mason-store --test newer_schema --test migration_lock
cargo test -q -p mason-daemon --lib -- update::tests
cargo test -q -p mason-daemon --test it -- schema_rollback
grep -q 'NewerSchema' crates/store/src/lib.rs
grep -q '"incompatible"' crates/daemon/src/update.rs
echo "s2405 OK"
