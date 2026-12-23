#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s1350 exit test (rewritten for decision 1658): scripts/select-exit-scripts.sh prints exactly the
# runnable scripts the daemon's selection file names, in its order and without repeats, leaves out the
# real and manual ones and the ones that no longer exist, prints every runnable script for `all` or
# when there is no file, and does no matching of its own: a changed path in the environment or in
# .mason/changed-files.txt selects nothing.
set -euo pipefail
cd "$(dirname "$0")/../.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"; rm -f .mason/changed-files.txt' EXIT
fail() { echo "s1350 FAIL: $*" >&2; exit 1; }
sel() { MASON_EXIT_SELECTION_FILE="$1" bash scripts/select-exit-scripts.sh 2>/dev/null; }

printf '# why\nscripts/exit/s1350.sh\n\nscripts/exit/s249.sh\nscripts/exit/s1350.sh\nscripts/exit/s1-real.sh\nscripts/exit/s99999.sh\n' > "$tmp/list"
got=$(sel "$tmp/list")
[ "$got" = "$(printf 'scripts/exit/s1350.sh\nscripts/exit/s249.sh')" ] || fail "a list printed: $got"

printf '# nothing\n' > "$tmp/empty"
[ -z "$(sel "$tmp/empty")" ] || fail "an empty selection printed scripts"

all=$(ls scripts/exit/*.sh | grep -Ev -- '-(real|manual)\.sh$')
printf '# every script\nall\n' > "$tmp/all"
[ "$(sel "$tmp/all")" = "$all" ] || fail "all did not print every runnable script"
[ "$(sel "$tmp/missing")" = "$all" ] || fail "a missing file did not print every runnable script"

# A changed-files list is not read: the daemon chose, the script does not.
mkdir -p .mason
printf 'crates/daemon/src/daemon.rs\n' > .mason/changed-files.txt
[ "$(sel "$tmp/empty")" = "" ] || fail "a changed path selected a script"
echo "s1350 OK"
