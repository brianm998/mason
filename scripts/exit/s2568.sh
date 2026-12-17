#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2568 exit test: in a project without [self], .mason/** and .github/workflows/** wait for the owner.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it minimal_protect::
cargo test -q -p mason-daemon --lib protect::tests::the_minimal_set
echo "s2568 OK"
