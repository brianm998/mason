#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2733 exit test: the two pinned release public keys are the same key.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
a=$(sed -n 's/^PINNED_PUBKEY="\(RW[^"]*\)"/\1/p' scripts/install.sh)
b=$(sed -n 's/^pub const PINNED_PUBKEY: &str = "\(RW[^"]*\)";/\1/p' crates/daemon/src/release.rs)
[ -n "$a" ] && [ "$a" = "$b" ] || { echo "pins differ: '$a' vs '$b'" >&2; exit 1; }
[ "${#a}" = 56 ] || { echo "pin is not 56 characters" >&2; exit 1; }
bash scripts/check-spdx.sh
echo "s2733 ok"
