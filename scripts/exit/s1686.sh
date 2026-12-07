#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1686 exit test: a stub release script killed mid-run is resumed with `watch`, and its steps
# and outcome are recorded once. The test lives in crates/daemon/tests/it/script_release.rs.
set -uo pipefail
cd "$(dirname "$0")/../.."
fail=0
cargo test -q -p mason-daemon --test it script_release:: >/dev/null 2>&1 || { echo "script_release tests RED"; fail=1; }
cargo test -q -p mason-adapter-api release_script >/dev/null 2>&1 || { echo "release_script unit tests RED"; fail=1; }
for f in docs/stages/s1686.md docs/decisions/1676-script-release-provider.md; do
  [ -s "$f" ] || { echo "missing $f"; fail=1; }
done
[ "$fail" -eq 0 ] && echo "s1686: green"
[ "$fail" -eq 0 ]
