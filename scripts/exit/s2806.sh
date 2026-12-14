#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2806 exit test: the Swift Needs you block shows an owner-action task's steps (decision 2562).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q 'hasOwnerAction' clients/swift/Sources/MonitorUI/Pages.swift
grep -q 'needs-you:open-checklist:' clients/swift/Sources/MonitorUI/Pages.swift
python3 -I - <<'PY'
import tomllib
t = tomllib.load(open("clients/features.toml", "rb"))
assert t["feature"]["owner-action-needs-you"]["swift"] == "done"
PY
echo "OK s2806"
