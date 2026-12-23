#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2893: mason-cache.yml looks the cache up first and skips its build on an exact hit.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -I - <<'PY'
import re,sys
t=open('.github/workflows/mason-cache.yml').read()
# The `warm` job only: the jobs after it (`warm-swift`, #2896) have no lookup step of their own.
warm=re.split(r'\n  (?=\S)',t.split('\n  warm:\n',1)[1])[0]
steps=re.split(r'\n      - ',warm.split('    steps:\n',1)[1])
steps=['- '+s if i==0 else s for i,s in enumerate(steps)]
assert 'id: lookup' in t, 'no lookup id'
li=[i for i,s in enumerate(steps) if 'id: lookup' in s]
assert li, 'no lookup step'
i=li[0]
assert 'Swatinem/rust-cache@' in steps[i] and 'lookup-only: ${{ github.event_name == \'push\' }}' in steps[i], 'lookup step wrong'
cond="if: steps.lookup.outputs.cache-hit != 'true'"
later=steps[i+1:]
assert len(later)>=3, 'missing later steps'
for s in later:
    assert cond in s, 'later step not skipped: '+s[:60]
assert 'cargo test --workspace --no-run' in later[-1]
assert 'permissions:\n  contents: read' in t
PY
bash scripts/check-action-pins.sh
bash scripts/check-workflows.sh
