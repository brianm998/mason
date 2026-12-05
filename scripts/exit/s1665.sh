#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1665 exit test: the coverage map covers every test binary of the workspace (per-test function
# sets, files and reads, carried over per test, sharded, versioned) and an old map still decodes.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- covtext:: covmap:: remote::tests::a_due_map remote::tests::a_map_of_another_commit
cargo test -q -p mason-daemon --test it -- covmap_job
echo "s1665 passed"
