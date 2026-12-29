#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Checks of removed exit scripts that a row of docs/exit-scripts/lint.toml cannot express and
that read the whole tree (#3751, s3729). The suite `repo-scan` runs this for every change.

  python3 -I scripts/check-shrunk-scripts.py

Run from the repository root. Needs no build.
"""
import glob
import os
import re
import subprocess
import sys

# Modules of the daemon's `it` target that were targets of their own.
FOLDED = ["base_red_group", "circling", "disk_history", "fetch_deadline", "landing_new_tests", "landing_skip"]


def read(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        return f.read()


def names_target(text, name):
    return re.search(rf"--test {name}(?![A-Za-z0-9_])", text) is not None


def main():
    bad = []
    scripts = sorted(glob.glob("scripts/exit/*.sh"))
    if not scripts:
        bad.append("no exit script found: run from the repository root")
    for p in scripts:
        o = subprocess.run(["bash", "-n", p], capture_output=True, text=True, errors="replace")
        if o.returncode != 0:
            bad.append(f"{p} does not parse: {o.stderr.strip()}")
        # `limits` and `stop` are modules of `it` now. s576 names them on purpose.
        if not p.endswith("/s576.sh"):
            bad += [f"{p} runs --test {m}" for m in ("limits", "stop") if names_target(read(p), m)]

    # `sed -i -e` on macOS leaves `name-e` behind.
    tracked = subprocess.run(["git", "ls-files", "-z"], capture_output=True, check=True).stdout
    bad += [f"stray file: {p.decode(errors='replace')}" for p in tracked.split(b"\0") if p.endswith(b"-e")]

    # Each top-level file is its own linked test binary; new integration tests go under tests/it/.
    top = "crates/daemon/tests"
    n = len(glob.glob(f"{top}/*.rs"))
    if n > 21:
        bad.append(f"{n} top-level daemon test files (at most 21)")
    runners = [os.path.join(d, f) for t in ("scripts", ".github", ".mason") for d, _, fs in os.walk(t) for f in fs]
    texts = {p: read(p) for p in runners if not p.endswith(".pyc")}
    for m in FOLDED:
        if os.path.exists(f"{top}/{m}.rs"):
            bad.append(f"{m} is a target again")
        if not os.path.exists(f"{top}/it/{m}.rs"):
            bad.append(f"{top}/it/{m}.rs is missing")
        bad += [f"{p} runs --test {m}" for p, text in texts.items() if names_target(text, m)]

    for line in read(".mason/smoke-tests.txt").splitlines():
        words = line.split()
        if line.startswith("#") or "--test" not in words[:-1]:
            continue
        name = words[words.index("--test") + 1]
        if not (glob.glob(f"crates/*/tests/{name}.rs") or glob.glob(f"crates/*/tests/{name}/main.rs")):
            bad.append(f"no test target {name} for line: {line}")

    for line in bad:
        print(line)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
