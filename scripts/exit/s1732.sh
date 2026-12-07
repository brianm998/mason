#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1732 exit test: a session on account A hits a limit, the task shows the wait, and
# `mason task move` (the request behind it) restarts it on B with a handoff note, and it lands.
# A real daemon on a scratch repository with the scripted agent; no network, nothing timed.
# Only cargo test lines, so the cargo suite answers it instead of a second cold build here.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib -- moves::tests
cargo test -q -p mason-daemon --test it -- provider_move
echo "s1732 passed"
