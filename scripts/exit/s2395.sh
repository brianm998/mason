#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2395 exit test: compose-deb-e2e probes removal with dpkg-query, not dpkg -L (decision 2170).
set -euo pipefail
cd "$(dirname "$0")/../.."

python3 -I - <<'PY'
import re, subprocess
t = open(".github/workflows/release.yml").read()
m = re.search(r"\n  compose-deb-e2e:\n(.*?)\n  compose-msi-e2e:", t, re.S)
assert m, "job not found"
block = m.group(1)
assert "dpkg-query -W -f='${db:Status-Abbrev}' mason-monitor" in block, "dpkg-query probe missing"
assert "if dpkg -L mason-monitor" not in block, "dpkg -L probe remains"
for need in ['package still installed', 'sudo dpkg -r mason-monitor', 'test ! -e "$root"']:
    assert need in block, need
run = block.split("- run: |\n", 1)[1]
body = "\n".join(l[10:] for l in run.splitlines())
subprocess.run(["bash", "-n"], input=body.encode(), check=True)
PY
python3 scripts/tests/release_workflow.py
bash scripts/check-workflows.sh
echo "OK s2395"
