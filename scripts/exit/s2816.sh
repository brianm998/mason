#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2816 exit test: node results only for the declared file, a viewer call decided without its
# query, and the session route changes things only by POST.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
# Only this task's access test: the route-table census test is owned by its own task.
cargo test -q -p mason-core --lib -- access::tests::a_query_does_not_hide_an_owner_route
cargo test -q -p mason-daemon --lib -- node_exec::tests
cargo test -q -p mason-daemon --test it -- node_results_and_session::
echo "s2816: all checks passed"
