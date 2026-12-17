#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2120 exit test: owner waits stop holding capacity and expire to a safe default. A real daemon
# on a scratch repository: a task that needs attention does not block admission, a low-risk card
# takes its recommendation after the window on a driven clock and others get one reminder, an
# orphaned landing attempt is queued again, and health leaves a task with an open card alone.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- owner_wait::tests inflight::tests
cargo test -q -p mason-daemon --test it -- owner_wait::
echo "s2120 OK"
