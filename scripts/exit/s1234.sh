#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1234 exit test: with one test node and a call whose second check is running there, the replayed
# call after a restart gets that job's result delivered and starts neither check again; a lost job
# sends the check elsewhere (decision 1224). The restart is the files a dead coordinator leaves.
set -euo pipefail
cd "$(dirname "$0")/../.."
# One build and one run: each script has a time limit. The unit tests of the same change run
# with the cargo suite.
cargo test -q -p mason-daemon --test nodes -- a_replay_ a_node_job_nobody_can_collect
