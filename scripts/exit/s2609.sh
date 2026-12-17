#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2609 exit test: a missing results file's red note quotes the runner's code, signal, run time and phase.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --lib remote_tests::a_
echo "s2609 ok"
