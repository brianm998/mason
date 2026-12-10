#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2280 exit test (#2237): .mason/mason.toml has check = "build" and check = "unit" suites for the Swift
# and Compose clients, routed from clients/swift/** and clients/compose/**, bound to no level.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -I - .mason/mason.toml <<'PY'
import re, sys


def load(path):
    # A small reader for the lines this script needs (tomllib is missing from older node pythons).
    d = {"suite": {}, "impact": {}, "binding": {}, "step": {}}
    sec = None
    for line in open(path):
        line = line.rstrip("\n")
        m = re.match(r"^\[([^\]]+)\]\s*$", line)
        if m:
            sec = m.group(1).split(".")
            if sec[0] == "suite":
                d["suite"].setdefault(sec[1], {})
            elif sec[0] == "binding":
                d["binding"].setdefault(sec[1], {})
            elif sec[0] == "step":
                d["step"].setdefault(sec[1], {})
            continue
        m = re.match(r'^("[^"]+"|[A-Za-z0-9_-]+) = (.*)$', line)
        if not m or sec is None:
            continue
        key, val = m.group(1).strip('"'), m.group(2)
        if val.startswith("["):
            val = re.findall(r'"([^"]*)"', val)
        elif val.startswith('"'):
            val = val[1:val.index('"', 1)]
        if sec[0] == "impact":
            d["impact"][key] = val
        elif sec[0] in ("suite", "step", "binding"):
            d[sec[0]][sec[1]][key] = val
    return d


d = load(sys.argv[1])
suites, impact = d["suite"], d["impact"]
bound = set(d.get("binding", {}))
test_suites = d["step"]["test"]["suites"]


def fail(msg):
    print("FAIL: " + msg, file=sys.stderr)
    sys.exit(1)


for glob, client in (("clients/swift/**", "swift"), ("clients/compose/**", "compose")):
    for kind in ("build", "unit"):
        name = "%s-%s" % (client, kind)
        s = suites.get(name)
        if not s or s.get("check") != kind:
            fail("%s is missing or its check is not %r" % (name, kind))
        if name in test_suites or s.get("level") in bound:
            fail("%s would run in the test step or landing" % name)
        if name not in impact.get(glob, []):
            fail("[impact] %r does not name %s" % (glob, name))
for glob in ("crates/**", "Cargo.*"):
    for n in impact[glob]:
        if n.startswith(("swift-", "compose-")) and n.endswith(("-build", "-unit")):
            fail("[impact] %r waits for a client check %s" % (glob, n))
print("s2280 OK")
PY
