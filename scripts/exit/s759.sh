#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s759 exit test (rewritten for decision 1658): in a one-commit clone with no base,
# run-changed-exit-scripts.sh runs the scripts the daemon's selection file in the snapshot
# (.mason/exit-selection.txt) names, every script when it says `all`, and every script (saying so)
# when there is no file: it never guesses from a change. The snapshot test in
# crates/daemon/src/remote.rs covers the file's creation.
set -euo pipefail
# The CI shard env must not reach a one-commit repo that has no run-exit-scripts.sh, and the
# run's time budget would add a summary line to the output compared below. A check that names
# the scripts to run (MASON_EXIT_ONLY, MASON_EXIT_SELECTION_FILE) names none of that repo's.
unset MASON_EXIT_SHARD MASON_EXIT_PLAN MASON_EXIT_ONLY MASON_EXIT_SELECTION_FILE MASON_RUN_BUDGET_S
cd "$(dirname "$0")/../.."
root=$PWD
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
git init -q -b main repo
cd repo
g() { git -c user.name=t -c user.email=t@t "$@"; }
mkdir -p scripts/exit .mason
cp "$root/scripts/run-changed-exit-scripts.sh" "$root/scripts/select-exit-scripts.sh" "$root/scripts/cargo-only.sh" scripts/
printf '#!/bin/bash\nexit 0\n' > scripts/exit/s001.sh
printf '#!/bin/bash\nexit 1\n' > scripts/exit/s002.sh
g add -A && g commit -qm one
echo "== no selection file: every script runs, and the run says why"
set +e; out=$(MASON_BASE=nope bash scripts/run-changed-exit-scripts.sh 2>&1); rc=$?; set -e
[ "$rc" -ne 0 ] && echo "$out" | grep -qx "PASS s001" && echo "$out" | grep -qx "FAIL s002" \
  && echo "$out" | grep -q "^exit-scripts: no selection from the daemon; running all 2" || { echo "$out" >&2; echo "FAILED" >&2; exit 1; }
echo "== selection file: the named script runs"
printf '# exit-scripts: 1 of 2 scripts selected\nscripts/exit/s001.sh\n' > .mason/exit-selection.txt
out=$(MASON_BASE=nope bash scripts/run-changed-exit-scripts.sh 2>&1) || { echo "$out" >&2; echo "FAILED" >&2; exit 1; }
# The runner prints each script's time too (#1277), and the selection's own summary line.
[ "$(printf '%s\n' "$out" | grep -v '^MASON-EXIT-TIME ' | grep -v '^exit-scripts: ')" = "PASS s001" ] || { echo "$out" >&2; echo "FAILED: wanted PASS s001" >&2; exit 1; }
printf 'scripts/exit/s002.sh\n' > .mason/exit-selection.txt
set +e; out=$(bash scripts/run-changed-exit-scripts.sh 2>&1); rc=$?; set -e
[ "$rc" -ne 0 ] && echo "$out" | grep -qx "FAIL s002" && ! echo "$out" | grep -qx "PASS s001" || { echo "$out" >&2; echo "FAILED" >&2; exit 1; }
echo "== all: both run"
printf 'all\n' > .mason/exit-selection.txt
set +e; out=$(bash scripts/run-changed-exit-scripts.sh 2>&1); rc=$?; set -e
[ "$rc" -ne 0 ] && echo "$out" | grep -qx "PASS s001" && echo "$out" | grep -qx "FAIL s002" || { echo "$out" >&2; echo "FAILED" >&2; exit 1; }
echo "s759 OK"
