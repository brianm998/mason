#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1331 exit test: the owner sets a node's max_jobs through the daemon and the next poll carries it.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1331.md
cargo test -q -p mason-daemon --test nodes the_owner_sets_a_nodes_max_jobs_in_daemon_toml_and_the_next_poll_carries_it
echo "OK s1331"
