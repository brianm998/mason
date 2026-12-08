#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2114 exit test: a recovered agent step serves its contract socket before it waits for an
# LLM session (#2086).
#  1. A daemon restarted with the `llm:claude` limit at 0 (no session can ever be granted) still
#     answers on the recovered run's contract socket, with and without a pause in force.
#  2. A replayed run_check (same call id) is answered as a replay: no `run_check: base fold` line
#     (unit tests in crates/daemon/src/jobs.rs and tests/it/replay.rs).
#  3. Fixtures that copy a binary ad-hoc sign it (`codesign -s -`): these tests copy none, they
#     run the cargo-built masond directly.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- recovered_socket 2>&1 | tail -5
cargo test -q -p mason-daemon --test it -- replay 2>&1 | tail -5
grep -q "recovered agent: contract socket served again" crates/daemon/src/jobs.rs
echo "s2114 OK"
