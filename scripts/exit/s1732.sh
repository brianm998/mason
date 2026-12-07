#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1732 exit test: a session on account A hits a limit, the task shows the wait, and
# `mason task move` (the request behind it) restarts it on B with a handoff note, and it lands.
# A real daemon on a scratch repository with the scripted agent; no network, nothing timed.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s1732.md
cargo test -q -p mason-daemon --lib -- moves::tests
cargo test -q -p mason-daemon --test it -- provider_move
grep -q 'move_session' crates/daemon/src/jobs.rs
grep -q '/tasks/{id}/move' crates/daemon/src/http.rs
echo "s1732 OK"
