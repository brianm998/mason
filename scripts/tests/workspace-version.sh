#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The workspace version lives only in the root Cargo.toml: no crate manifest repeats it on an
# internal path dependency, and every crate inherits it. Also checks the checker on a planted violation.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT

check() { python3 -I - "$1" <<'PY'
import sys, glob, tomllib
root = sys.argv[1]
bad = []
def walk(tbl, where):
    for k, v in tbl.items():
        if isinstance(v, dict):
            if k in ("dependencies", "dev-dependencies", "build-dependencies"):
                for name, d in v.items():
                    if isinstance(d, dict) and "path" in d and "version" in d:
                        bad.append(f"{where}: {name} has path and version")
            else:
                walk(v, where)
r = tomllib.load(open(f"{root}/Cargo.toml", "rb"))
if "version" not in r.get("workspace", {}).get("package", {}):
    bad.append("root Cargo.toml has no [workspace.package] version")
walk({"dependencies": r.get("workspace", {}).get("dependencies", {})}, "root")
for f in sorted(glob.glob(f"{root}/crates/*/Cargo.toml")):
    c = tomllib.load(open(f, "rb"))
    if c.get("package", {}).get("version") != {"workspace": True}:
        bad.append(f"{f}: version.workspace = true missing")
    walk(c, f)
if bad:
    print("\n".join(bad), file=sys.stderr); sys.exit(1)
PY
}

check .
mkdir -p "$tmp/crates/x"
printf '[workspace.package]\nversion = "0.1.0"\n' > "$tmp/Cargo.toml"
printf '[package]\nname = "x"\nversion.workspace = true\n[dependencies]\ny = { version = "0.1.0", path = "../y" }\n' > "$tmp/crates/x/Cargo.toml"
if check "$tmp" 2>/dev/null; then echo "checker missed a planted version" >&2; exit 1; fi
echo "workspace-version OK"
