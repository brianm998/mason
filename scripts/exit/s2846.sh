#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2846 exit test (#2622): the Timeline page is marked done for all four clients with no platform_reason or
# android_reason left, and the Compose geometry test reads the shared goldens in schemas/golden/timeline.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -I - <<'PY'
import re

on, feat = False, {}
for line in open("clients/features.toml"):
    t = line.strip()
    if t.startswith("["):
        on = (t == "[feature.task-timeline-page]")
    elif on:
        m = re.match(r'^([A-Za-z0-9_.-]+)\s*=\s*(.*)$', t)
        if m:
            feat[m.group(1)] = m.group(2).strip().strip('"')
for c in ("swift", "compose", "ios", "android"):
    assert feat.get(c) == "done", f"task-timeline-page {c} = {feat.get(c)!r}"
for k in ("platform_reason", "android_reason"):
    assert k not in feat, f"task-timeline-page still has {k}"

test = open("clients/compose/core/src/test/kotlin/mason/monitor/TimelineGeometryTest.kt").read()
assert "schemas/golden/timeline" in test, "TimelineGeometryTest does not read schemas/golden/timeline"
print("s2846 ok")
PY
