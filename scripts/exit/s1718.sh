#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1718 exit test: MASON's own .mason/mason.toml declares a suite with check = "build" and one with
# check = "unit" (so `run_check build` and `run_check unit` exist), neither is in [step.test] suites,
# their level is bound to nothing, and the [impact] lines for crates/**, Cargo.* and
# rust-toolchain.toml name both.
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
suites = d["suite"]


def fail(msg):
    print("FAIL: " + msg, file=sys.stderr)
    sys.exit(1)


named = {}
for kind in ("build", "unit"):
    # #2237 adds the client suites (swift-*, compose-*); the cargo one is the one checked here.
    found = [n for n, s in suites.items() if s.get("check") == kind and n.startswith("cargo-")]
    if len(found) != 1:
        fail("expected one cargo suite with check = %r, found %r" % (kind, found))
    named[kind] = found[0]

bound = set()
for b in d.get("binding", {}):
    bound.add(b)
test_suites = d["step"]["test"]["suites"]
for kind, n in named.items():
    if n in test_suites:
        fail("%s (check = %r) is in [step.test] suites" % (n, kind))
    level = suites[n].get("level")
    if level in bound:
        fail("%s has level %r, which a [binding.*] names" % (n, level))
    if not suites[n].get("command") or not suites[n].get("dev_command"):
        fail("%s lacks command or dev_command" % n)
    for glob in ("crates/**", "Cargo.*", "rust-toolchain.toml"):
        if n not in d["impact"].get(glob, []):
            fail("[impact] %r does not name %s" % (glob, n))
print("s1718 OK")
PY
