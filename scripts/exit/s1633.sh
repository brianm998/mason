#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1633 exit test: ProviderStatus carries one availability state per account: held (paused,
# waiting), full and accepting from fixtures, and costs_extra_now.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1633.md
cargo test -q -p mason-daemon --lib availability::
cargo test -q -p mason-daemon --test it availability::
echo "OK s1633"
