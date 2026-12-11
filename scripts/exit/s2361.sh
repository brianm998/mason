#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2361 exit test: compose-deb-e2e pipes no producer into head (decision 2136).
set -euo pipefail
cd "$(dirname "$0")/../.."

python3 -I - <<'PY'
import re, subprocess, sys
t = open(".github/workflows/release.yml").read()
m = re.search(r"\n  compose-deb-e2e:\n(.*?)\n  compose-msi-e2e:", t, re.S)
assert m, "job not found"
block = m.group(1)
assert "| head" not in block, "pipe into head remains"
for need in ['head -40 "$RUNNER_TEMP/files.txt"', 'head -40 "$RUNNER_TEMP/runtime.txt"', 'test -x "$launcher"',
             'lib/server/libjvm.so', "'\\.desktop$'", 'sudo dpkg -r mason-monitor',
             'package still installed', 'test ! -e "$root"']:
    assert need in block, need
run = block.split("- run: |\n", 1)[1]
body = "\n".join(l[10:] for l in run.splitlines())
subprocess.run(["bash", "-n"], input=body.encode(), check=True)
PY
bash scripts/check-workflows.sh
echo "OK s2361"
