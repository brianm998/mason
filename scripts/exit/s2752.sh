#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2752 exit test (#2621): the Timeline page is marked done for Swift and iOS, every timeline golden
# has its expected packing, and every state colour token exists in both palettes.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -I - <<'PY'
import glob, os, sys, tomllib

feat = tomllib.load(open("clients/features.toml", "rb"))["feature"]["task-timeline-page"]
for c in ("swift", "ios"):
    assert feat[c] == "done", f"task-timeline-page {c} = {feat[c]!r}"

goldens = [f for f in sorted(glob.glob("schemas/golden/timeline/*.json")) if not f.endswith(".expected.json")]
assert goldens, "no timeline goldens"
for f in goldens:
    exp = f[:-5] + ".expected.json"
    assert os.path.exists(exp), f"missing {exp}"

tok = tomllib.load(open("clients/tokens.toml", "rb"))["color"]
states = ["queued", "exploring", "developing", "testing", "review", "landing",
          "needs_attention", "failed", "proposed", "deferred"]
for mode in ("light", "dark"):
    for s in states:
        assert f"state_{s}" in tok[mode], f"state_{s} missing in color.{mode}"
print("s2752 OK")
PY
