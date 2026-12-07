#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1712 exit test: an update that waits for a held `compile` slot notices a finished build
# (with_compile_lease `done`), builds on a node only as `build_on_nodes` allows, refuses a node's
# wrong-architecture binaries, and goes on to its self-test with the slot never freed.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- node_build::tests update::tests::a_build_that_turns_up update::tests::the_build_asks_the_broker
cargo test -q -p mason-daemon --test it -- update_finished_build::
echo "s1712 passed"
