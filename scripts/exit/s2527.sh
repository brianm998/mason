#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 2527 exit test: a batch's suites run on the node whatever the host's load or disk.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --test nodes a_batch_lands_on_the_coordinator_while_its_suites_run_on_the_node
