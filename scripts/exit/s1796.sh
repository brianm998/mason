#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1796 exit test (decision 1786): release download totals, buckets, the route and the CLI.
#  1. The stage note carries its Summary line.
#  2. The pure arithmetic (month boundary, later-first-seen asset, falling count, other
#     releases, platform totals) passes its unit tests.
#  3. The route test (run by the workspace tests) seeds snapshot rows in a scratch daemon, calls GET /releases/downloads and
#     checks the sums, the before-tracking figure, the platform totals and the errors.
#  4. The CLI formats the route's answer (bucket table, release table, assets).
# Outcomes only, no timing assertions. A live daemon fed by GitHub is not run here.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
fail() { echo "s1796 FAIL: $*" >&2; exit 1; }
head -1 docs/stages/s1796.md | grep -q '^Summary: ' || fail "docs/stages/s1796.md has no Summary line"
need() { # need <expected passed> <cargo args...>
  local want=$1; shift
  local out
  out=$(cargo test -q "$@" 2>&1) || { echo "$out" >&2; fail "cargo test $*"; }
  echo "$out" | grep -q "$want passed" || { echo "$out" >&2; fail "$* did not run $want tests"; }
}
need 5 -p mason-releases --lib -- downloads::tests::buckets downloads::tests::an_asset downloads::tests::a_falling downloads::tests::other_releases
# The route test builds the daemon `it` binary, too slow for the exit-script budget; it runs in
# the workspace test step. Here we only check that it is present and registered.
grep -q 'fn ' crates/daemon/tests/it/release_downloads_route.rs || fail "route test missing"
grep -Fxq 'mason_it_modules::it_modules!();' crates/daemon/tests/it/main.rs || fail "route test not registered"
need 2 -p mason-pipeline --bin mason -- release::tests::downloads release::tests::a_record
echo "s1796 OK"
