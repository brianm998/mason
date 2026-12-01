#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1479 exit test: the two Linux-runner reds of `exit-scripts` stay fixed. The symlink test in
# xcodecache.rs is compiled only on unix (s193 type-checks the tests for Windows), and s162
# passes where no `claude` CLI is on PATH.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
fail() { echo "FAILED: $*" >&2; exit 1; }

echo "== 1. the symlink test is unix-only"
grep -B2 'fn a_symlinked_directory_is_mapped_under_both_names' crates/daemon/src/xcodecache.rs |
  head -n1 | grep -qx ' *#\[cfg(unix)\]' || fail "the symlink test in xcodecache.rs lacks #[cfg(unix)]"

echo "== 2. s162 brings its own agent binary"
grep -qx 'claude_bin = "$root/bin/claude"' scripts/exit/s162.sh || fail "s162.sh sets no claude_bin"

echo "== 3. s162 passes with no claude on PATH"
# Every command on PATH except claude, linked into one directory.
bare=$(mktemp -d /tmp/mason-s1479.XXXXXX)
trap 'rm -rf "$bare"' EXIT
IFS=: read -r -a dirs <<<"$PATH"
for d in "${dirs[@]}"; do
  for f in "$d"/*; do
    n=${f##*/}
    [ "$n" = claude ] || [ ! -x "$f" ] || [ -e "$bare/$n" ] || ln -s "$f" "$bare/$n"
  done
done
PATH=$bare bash scripts/exit/s162.sh
echo "s1479 ok"
