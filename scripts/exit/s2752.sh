#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2752 exit test (#2621): the Timeline page is marked done for Swift and iOS, every timeline golden
# has its expected packing, and every state colour token exists in both palettes.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -I - <<'PY'
import glob, os, re

def section(path, name):
    out, on = [], False
    for line in open(path):
        t = line.strip()
        if t.startswith("["):
            on = (t == "[" + name + "]")
        elif on:
            out.append(t)
    return out

def keys(lines):
    return {m.group(1): m.group(2) for l in lines for m in [re.match(r'^([A-Za-z0-9_.-]+)\s*=\s*(.*)$', l)] if m}

feat = {k: v.strip().strip('"') for k, v in keys(section("clients/features.toml", "feature.task-timeline-page")).items()}
for c in ("swift", "ios"):
    assert feat[c] == "done", f"task-timeline-page {c} = {feat[c]!r}"

goldens = [f for f in sorted(glob.glob("schemas/golden/timeline/*.json")) if not f.endswith(".expected.json")]
assert goldens, "no timeline goldens"
for f in goldens:
    exp = f[:-5] + ".expected.json"
    assert os.path.exists(exp), f"missing {exp}"

tok = {m: keys(section("clients/tokens.toml", "color." + m)) for m in ("light", "dark")}
states = ["queued", "exploring", "developing", "testing", "review", "landing",
          "needs_attention", "failed", "proposed", "deferred"]
for mode in ("light", "dark"):
    for s in states:
        assert f"state_{s}" in tok[mode], f"state_{s} missing in color.{mode}"
print("s2752 OK")
PY
