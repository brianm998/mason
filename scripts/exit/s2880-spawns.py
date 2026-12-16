# SPDX-License-Identifier: GPL-3.0-or-later
"""Count the bare thread spawns in crates/daemon/src (outside test modules) and compare them
with scripts/exit/s2880-spawns.allow. A spawn that is not listed, or a file with more spawns
than its line allows, fails: a panic in a bare thread leaves flags and claims set until the
daemon restarts (#2926). Use `--write` to regenerate the counts (keeps the reasons)."""
import os
import re
import sys

ROOT = os.path.join("crates", "daemon", "src")
ALLOW = os.path.join("scripts", "exit", "s2880-spawns.allow")
PAT = re.compile(r"thread::spawn\(|thread::Builder::new\(")


def counts():
    out = {}
    for d, _, fs in os.walk(ROOT):
        for f in fs:
            if not f.endswith(".rs"):
                continue
            p = os.path.join(d, f)
            n = 0
            for line in open(p, encoding="utf-8"):
                if line.startswith("#[cfg(test)]"):
                    break
                if line.lstrip().startswith("//"):
                    continue
                n += len(PAT.findall(line))
            if n:
                out[p] = n
    return out


def allowed():
    out = {}
    for line in open(ALLOW, encoding="utf-8"):
        if not line.strip() or line.startswith("#"):
            continue
        path, n, why = line.rstrip("\n").split("\t", 2)
        assert why.strip(), f"{path}: a reason is required"
        out[path] = (int(n), why)
    return out


def main():
    got = counts()
    if "--write" in sys.argv:
        old = allowed() if os.path.exists(ALLOW) else {}
        keep = open(ALLOW, encoding="utf-8").read().split("\n\n", 1)[0] if old else ""
        lines = [keep, ""] if keep else []
        for p in sorted(got):
            why = old.get(p, (0, "existing before #2926; not audited: wrap in catch_unwind or justify"))[1]
            lines.append(f"{p}\t{got[p]}\t{why}")
        open(ALLOW, "w", encoding="utf-8").write("\n".join(lines) + "\n")
        return 0
    ok = allowed()
    bad = 0
    for p, n in sorted(got.items()):
        have = ok.get(p, (0, ""))[0]
        if n > have:
            print(f"FAIL {p}: {n} bare thread spawn(s), {have} allowed; run the body under catch_unwind "
                  f"with guards, or list it in {ALLOW} with the reason it is safe", file=sys.stderr)
            bad += 1
    for p in ok:
        if p not in got or got[p] < ok[p][0]:
            print(f"FAIL {p}: the allow-list names more spawns than the file has; lower it", file=sys.stderr)
            bad += 1
    return 1 if bad else 0


sys.exit(main())
