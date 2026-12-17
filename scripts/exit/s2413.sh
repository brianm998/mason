#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2413 exit test: a conflict resolution is held to the conflicted files and inspected (decision 2188).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-landing --test batch a_resolver_that
cargo test -q -p mason-daemon --test it resolver_scope::
echo "OK s2413"
