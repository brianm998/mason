#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2425 exit test: the landing exit tier runs the batch's own exit scripts (decision 2200), and
# its suite carries a timeout.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
python3 - <<'PY'
import re
t = open(".mason/mason.toml").read()
m = re.search(r"^\[suite\.exit-scripts-landing\]\n(.*?)(?=^\[)", t, re.S | re.M)
assert m and re.search(r"^timeout\s*=", m.group(1), re.M), "exit-scripts-landing has no timeout"
PY
out=$(cargo test -q -p mason-daemon --test it landing_exit_own 2>&1) || { echo "$out"; exit 1; }
echo "$out" | grep -E '^test result' | tail -1
echo "s2425 OK"
