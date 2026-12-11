#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Check packaging/windows/mason.wxs: every Component has a fixed unique GUID (no "*") and
exactly one HKCU RegistryValue keypath, and no File is a keypath (task 2298)."""
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

path = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parents[2] / "packaging/windows/mason.wxs"
text = path.read_text()
errors = []
if re.search(r'Guid\s*=\s*"\*"', text):
    errors.append('Guid="*" found')
root = ET.fromstring(text)
ns = "{http://schemas.microsoft.com/wix/2006/wi}"
guids = set()
comps = list(root.iter(ns + "Component"))
if not comps:
    errors.append("no components found")
for c in comps:
    cid = c.get("Id")
    g = c.get("Guid", "")
    if not re.fullmatch(r"[0-9A-Fa-f]{8}(-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}", g):
        errors.append(f"{cid}: Guid {g!r} is not a fixed GUID")
    if g.upper() in guids:
        errors.append(f"{cid}: duplicate Guid")
    guids.add(g.upper())
    keys = [r for r in c.iter(ns + "RegistryValue") if r.get("KeyPath") == "yes" and r.get("Root") == "HKCU"]
    if len(keys) != 1:
        errors.append(f"{cid}: needs exactly one HKCU registry keypath, has {len(keys)}")
    for f in c.iter(ns + "File"):
        if f.get("KeyPath") != "no":
            errors.append(f"{cid}: file {f.get('Id')} must have KeyPath=\"no\"")
# ICE64: every Directory under LocalAppDataFolder needs a RemoveFolder (task 2338).
removed = set()
for ref in root.iter(ns + "DirectoryRef"):
    for rf in ref.iter(ns + "RemoveFolder"):
        removed.add(rf.get("Directory") or ref.get("Id"))
for rf in root.iter(ns + "RemoveFolder"):
    if rf.get("Directory"):
        removed.add(rf.get("Directory"))


def walk(d, under):
    for sub in d.findall(ns + "Directory"):
        if under and sub.get("Id") not in removed:
            errors.append(f"directory {sub.get('Id')} under LocalAppDataFolder has no RemoveFolder (ICE64)")
        walk(sub, under or sub.get("Id") == "LocalAppDataFolder")


for top in root.iter(ns + "Directory"):
    if top.get("Id") == "TARGETDIR":
        walk(top, False)
if errors:
    print("\n".join(errors))
    sys.exit(1)
print(f"wxs ok: {len(comps)} components")
