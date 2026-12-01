#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1481 exit test: xcodecache.rs has no ungated std::os::unix use (the Windows check), its tests pass,
# and a cargo suite run beside exit scripts stays green in a tree without scripts/cargo-only.sh.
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
# A tree without scripts/cargo-only.sh keeps the cargo suite's own status (s422's red test).
cargo test -q -p mason-daemon --lib a_tree_without_the_cargo_only_script || exit 1
cargo test -q -p mason-daemon --test it suite_builds::exit_scripts_ || exit 1
echo "s1481 OK"
