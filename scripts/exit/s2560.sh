#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2560 exit test (task #2389): an import swap, a `mod` line, a macro or a new source file no
# longer selects nothing: the package runs whole with its dependents' test targets.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --test it narrow_unmodelled
cargo test -p mason-daemon --lib covtext::tests::a_pub_use_swap
cargo test -p mason-daemon --lib exitcov::tests::a_use_or_mod_hunk
