#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2816 exit test: node results only for the declared file, a viewer call decided without its
# query, and the session route changes things only by POST.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-core --lib -- access::tests
cargo test -q -p mason-daemon --lib -- node_exec::tests
cargo test -q -p mason-daemon --test it -- node_results_and_session::
echo "s2816: all checks passed"
