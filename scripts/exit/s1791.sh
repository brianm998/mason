#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 1791 exit test: a command-path base check runs where its red ran (a node, or GitHub), and
# a red here goes to a node or GitHub only under a remote mode and a heat hold.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib basecheck::tests::
