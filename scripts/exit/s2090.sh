#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2090 exit test: `task diagnose` names the owner through the one helper (decision 1865).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2090.md
python3 -I - <<'PY'
import re
s = open("crates/cli/src/main.rs").read()
i = s.index('"diagnose" => {')
arm = s[i:i + 400]
assert "act_as_owner();" in arm, "the diagnose arm does not call act_as_owner"
body = s.replace(s[s.index("fn act_as_owner()"):s.index("fn owner_identity()")], "")
assert not re.search(r'set_var\("MASON_AS", u\)', body), "a hand-copied MASON_AS block remains"
PY
cargo test -q -p mason-pipeline act_as_owner
cargo test -q -p mason-daemon --test it owner_identity
echo "OK s2090"
