#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 1617 exit test: the owner chat's one message model. A daemon with the scripted agent opens
# a session, a message is answered with partial text and then a stored agent message with a kind,
# a tool row with meta and an edit row; a second turn is stopped and the session stays open.
# Also the adapters' delta parsing, the store's kinds and the migration lock.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-adapters text_deltas
cargo test -q -p mason-adapters deltas_come_before
cargo test -q -p mason-store --test owner_kinds
cargo test -q -p mason-store --test migration_lock
cargo test -q -p mason-daemon --lib usersession::
cargo test -q -p mason-daemon --test it -- chat_model:: owner_session::
