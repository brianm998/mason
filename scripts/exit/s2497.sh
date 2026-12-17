#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2497 exit test (task 2378, decision 2272): the daemon derives the caller's principal. Against
# a daemon served on loopback and the LAN router: a run token never approves, forces, lands,
# skips, quarantines, answers or raises a budget whatever name it writes; an agent's filing is
# `OwnerAgent` and `explored` is not honoured; the owner secret still approves; an owner device
# and a viewer are refused the local-only routes. The route access table has exactly one row per
# route. No model, no network, no timing assertions.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-core access::
cargo test -q -p mason-daemon --lib principal::
cargo test -q -p mason-daemon --test it principals::
echo "s2497: ok"
