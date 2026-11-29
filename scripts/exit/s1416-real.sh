#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1416 exit test, real Xcode (a Mac with Xcode 26 or later; `build` only, never `test`):
# two worktrees at different paths build the fixture with one compilation cache store. The
# first build misses, the second reports cache hits. A third, with the cache off, is the
# baseline. The settings are the ones masond puts in a step's environment
# (crates/daemon/src/taskcache.rs, `xcode_cache_vars`).
set -euo pipefail
repo="$(cd "$(dirname "$0")/../.." && pwd -P)"
# Spaces in the paths on purpose: MASON's worktrees are under "Application Support".
root="$(mktemp -d "${TMPDIR:-/tmp}/s1416 real.XXXXXX")"
root="$(cd "$root" && pwd -P)"
store="$root/store"

# build <name> <on|off>: a worktree at "$root/w/<name>", derived data outside it, as a
# suite with its own build directory has.
build() {
  local wt="$root/w/$1" dd="$root/c/$1" log="$root/$1.log"
  mkdir -p "$wt" "$dd" "$store"
  cp -R "$repo/scripts/fixtures/xcode-cache/." "$wt/"
  (
    cd "$wt"
    if [ "$2" = on ]; then
      export COMPILATION_CACHE_ENABLE_CACHING=YES
      export COMPILATION_CACHE_CAS_PATH="$store"
      export COMPILATION_CACHE_ENABLE_DIAGNOSTIC_REMARKS=YES
      export SWIFT_ENABLE_PREFIX_MAPPING=YES CLANG_ENABLE_PREFIX_MAPPING=YES
      maps="\"$wt=/^mason-worktree\" \"$dd=/^mason-task-cache\""
      export SWIFT_OTHER_PREFIX_MAPPINGS="$maps" CLANG_OTHER_PREFIX_MAPPINGS="$maps"
    fi
    xcodebuild -scheme Fix -destination 'platform=macOS' -derivedDataPath "$dd/dd" \
      -showBuildTimingSummary build >"$log" 2>&1
  ) || { tail -n 40 "$log" >&2; echo "build $1 failed; log: $log" >&2; exit 1; }
  echo "== $1 (cache $2): log $log"
  grep -iE 'cache (hit|miss)|cacheable|hits /|CompilationCache|SwiftCompile|CompileC ' "$log" |
    cut -c1-200 | head -n 60 || true
}

build a on
build b on
build c off

hits="$(grep -ciE 'cache hit' "$root/b.log" || true)"
[ "$hits" -gt 0 ] || { echo "the second worktree reported no cache hits; see $root" >&2; exit 1; }
echo "s1416-real: the second worktree reported $hits cache-hit lines; store $(du -sh "$store" | cut -f1); kept in $root"
find "$store" -maxdepth 3 | sed "s|$store|<store>|" | head -n 30
