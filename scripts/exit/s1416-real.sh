#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1416 exit test, real Xcode (a Mac with Xcode 26 or later; `build` only, never `test`):
# two worktrees at different paths build the fixture with one compilation cache store. The
# first build fills it, the second must report cache hits. A third, with the cache off, is the
# baseline. The settings and the way they are passed (XCODE_XCCONFIG_FILE) are the ones
# masond uses (crates/daemon/src/xcodecache.rs).
set -euo pipefail
repo="$(cd "$(dirname "$0")/../.." && pwd -P)"
# A space in the paths on purpose: MASON's worktrees are under "Application Support".
tmp="${TMPDIR:-/tmp}"
root="$(mktemp -d "${tmp%/}/s1416 real.XXXXXX")"
store="$root/store"
mkdir -p "$store"

# maps <dir> <name>: the mapping entries for a directory under both its names.
maps() {
  local real
  real="$(cd "$1" && pwd -P)"
  printf '"%s=%s"' "$1" "$2"
  [ "$real" = "$1" ] || printf ' "%s=%s"' "$real" "$2"
}

# build <name> <on|off>: a worktree at "$root/w/<name>"; its derived data is outside it.
build() {
  local wt="$root/w/$1" dd="$root/dd/$1" log="$root/$1.log" m
  mkdir -p "$wt" "$dd"
  cp -R "$repo/scripts/tests/xcode-cache/." "$wt/"
  (
    cd "$wt"
    if [ "$2" = on ]; then
      m="$(maps "$wt" /^mason-worktree) \"\$(OBJROOT)=/^mason-obj\" \"\$(SYMROOT)=/^mason-sym\""
      m="$m \"\$(MODULE_CACHE_DIR)=/^mason-modules\""
      cat >"$root/$1.xcconfig" <<EOF
COMPILATION_CACHE_ENABLE_CACHING = YES
COMPILATION_CACHE_CAS_PATH = $store
SWIFT_ENABLE_PREFIX_MAPPING = YES
CLANG_ENABLE_PREFIX_MAPPING = YES
SWIFT_OTHER_PREFIX_MAPPINGS = \$(inherited) $m
CLANG_OTHER_PREFIX_MAPPINGS = \$(inherited) $m
EOF
      export XCODE_XCCONFIG_FILE="$root/$1.xcconfig"
    fi
    xcodebuild -scheme Fix -destination 'platform=macOS' -derivedDataPath "$dd" build \
      >"$log" 2>&1
  ) || { tail -n 40 "$log" >&2; echo "build $1 failed; log: $log" >&2; exit 1; }
  echo "== $1 (cache $2): log $log"
  # Compile tasks the build system ran or replayed, by kind.
  grep -E '^(SwiftCompile|CompileC|SwiftEmitModule|SwiftExplicitDependency[A-Za-z]*|ScanDependencies) ' \
    "$log" | awk '{print $1}' | sort | uniq -c || true
  grep -E 'cacheable tasks' "$log" || echo "(no cache summary line)"
}

build a on
build b on
build c off

line="$(grep -E '[0-9]+ hits / [0-9]+ cacheable tasks' "$root/b.log" | tail -n 1 || true)"
hits="$(printf '%s' "$line" | sed -nE 's/.*[^0-9]([0-9]+) hits \/.*/\1/p')"
[ "${hits:-0}" -gt 0 ] ||
  { echo "the second worktree reported no cache hits; see $root" >&2; exit 1; }
echo "s1416-real: second worktree: $line; store $(du -sh "$store" | cut -f1); kept in $root"
ls "$store"
echo "RESULT s1416-real: the second worktree reported compilation cache hits $(date +%F)"
