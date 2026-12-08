#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Keep crates/workspace-hack/Cargo.toml unifying the features of shared dependencies.

`cargo test -p a` resolves only a's features, so groups of a narrowed run that name different
packages build the shared crates with different features, and cargo rebuilds them (decision 1568).
The workspace-hack crate (every workspace crate depends on it) asks for the union.

  python3 -I scripts/lib/workspace-hack.py          rewrite the hack's dependency list
  python3 -I scripts/lib/workspace-hack.py --check  exit 1 if a crate's features still differ

A rewrite only adds crates and features; it repeats until nothing differs. Needs cargo and the registry the build already uses.
"""
import collections
import json
import re
import subprocess
import sys
import tomllib

HACK = "crates/workspace-hack/Cargo.toml"


def cargo(*a):
    r = subprocess.run(["cargo", *a], capture_output=True, text=True, check=False)
    if r.returncode != 0:
        sys.exit(f"cargo {' '.join(a[:2])} failed:\n{r.stderr}")
    return r


def differing():
    meta = json.loads(cargo("metadata", "--format-version", "1").stdout)
    ws = set(meta["workspace_members"])
    seen = collections.defaultdict(dict)
    for p in meta["packages"]:
        if p["id"] not in ws or p["name"] == "mason-workspace-hack":
            continue
        out = cargo("tree", "-p", p["name"], "--edges", "normal,build,dev",
                    "--format", "{p}|{f}", "--prefix", "none",
                    # CI sets CARGO_TERM_COLOR=always, which colours the feature lists.
                    "--color", "never").stdout
        for line in out.splitlines():
            line = line.replace(" (*)", "").replace(" (proc-macro)", "")
            if "(/" in line or "|" not in line:
                continue
            n, f = line.split("|", 1)
            name, ver = n.split()[:2]
            # cargo tree prints no features on some repeated nodes: an empty list is no evidence.
            got = frozenset(x for x in f.split(",") if x)
            if got:
                cur = seen[(name, ver.lstrip("v"))]
                cur[p["name"]] = cur.get(p["name"], frozenset()) | got
    res = {}
    for key, per in seen.items():
        if len(set(per.values())) > 1:
            res[key] = sorted(frozenset().union(*per.values()))
    return res


def write(res):
    old = tomllib.load(open(HACK, "rb"))
    entries = {}  # (section, key) -> (package, version, features)
    for sec, deps in (("dependencies", old.get("dependencies", {})),
                      ("unix", old.get("target", {}).get("cfg(unix)", {}).get("dependencies", {}))):
        for key, d in deps.items():
            entries[(sec, key)] = (d.get("package", key), d["version"], set(d.get("features", [])))
    for (name, ver), feats in res.items():
        sec = "unix" if name == "nix" else "dependencies"
        major = ver.split(".")[0] if ver.split(".")[0] != "0" else ".".join(ver.split(".")[:2])
        hit = [k for k, v in entries.items() if k[0] == sec and v[0] == name
               and v[1].lstrip("^=").startswith(".".join(ver.split(".")[:2] if ver.startswith("0.") else ver.split(".")[:2]))]
        if hit:
            entries[hit[0]] = (name, entries[hit[0]][1], entries[hit[0]][2] | set(feats))
        else:
            clash = [k for k, v in entries.items() if v[0] == name]
            key = name if not clash else f"{name}{major}"
            entries[(sec, key)] = (name, ".".join(ver.split(".")[:2]), set(feats))
    head = open(HACK).read().split("[dependencies]")[0]
    out = [head.rstrip("\n"), "", "[dependencies]"]
    for sec, title in (("dependencies", None), ("unix", "[target.'cfg(unix)'.dependencies]")):
        if title:
            out += ["", title]
        for (s, key), (pkg, ver, feats) in sorted(entries.items()):
            if s != sec:
                continue
            p = f'package = "{pkg}", ' if pkg != key else ""
            fs = ", ".join(f'"{x}"' for x in sorted(feats))
            out.append(f'{key} = {{ {p}version = "{ver}", default-features = false, features = [{fs}] }}')
    open(HACK, "w").write("\n".join(out) + "\n")


def main():
    check = "--check" in sys.argv
    for _ in range(8):
        res = differing()
        if check:
            for (n, v), f in sorted(res.items()):
                print(f"{n} {v}: features differ between packages")
            return 1 if res else 0
        if not res:
            return 0
        write(res)
    print("did not settle", file=sys.stderr)
    return 1


sys.exit(main())
