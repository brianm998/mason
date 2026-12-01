#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1481 exit test: xcodecache.rs has no ungated std::os::unix use (the Windows check), and its tests pass.
set -uo pipefail
cd "$(dirname "$0")/../.."
f=crates/daemon/src/xcodecache.rs
# Each use needs a cfg(unix) attribute above it, within the same item.
bad=$(awk '
  /^[[:space:]]*#\[cfg\(.*unix/ {gated=1; next}
  /std::os::unix/ { if (!gated) print NR": "$0 }
  /^    }[[:space:]]*$/ {gated=0}' "$f")
if [ -n "$bad" ]; then echo "ungated unix use:"; echo "$bad"; exit 1; fi
echo "no ungated std::os::unix use"
cargo test -q -p mason-daemon --lib xcodecache:: || exit 1
echo "s1481 OK"
