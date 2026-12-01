#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Nothing restarts a task that is making progress (decision 1447): two fake tasks are in a running
# batch, held while it verifies; a health `restart_round` on one is refused naming the batch (so
# are the owner's retry and the health session's release_holder), and both land. The other cases of
# the rule run too: queued, waiting, a live agent, an open remote run, a failed task.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-core --lib restart::
cargo test -q -p mason-daemon --test it restart_rule::
