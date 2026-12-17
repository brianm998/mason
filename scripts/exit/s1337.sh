#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1337 exit test: an unrelated base move does not make a check merge the base (decision 1327).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib basefold::tests::an_unrelated_base_move_is_not_folded_but_a_shared_file_is
echo "OK s1337"
