#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2347 exit test: the minisign key pinned in scripts/install.sh is a real key and the same one
# release.rs pins.
set -euo pipefail
cd "$(dirname "$0")/../.."
line=$(grep -E '^PINNED_PUBKEY="RW[A-Za-z0-9+/=]{54}"$' scripts/install.sh) \
  || { echo "FAILED: install.sh does not pin a minisign key" >&2; exit 1; }
key=${line#PINNED_PUBKEY=\"}; key=${key%\"}
grep -qF "pub const PINNED_PUBKEY: &str = \"$key\";" crates/daemon/src/release.rs \
  || { echo "FAILED: release.rs does not pin the same key as install.sh" >&2; exit 1; }
echo "s2347: ok"
