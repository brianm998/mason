#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2759: the macOS App Sandbox monitor build and its TestFlight workflow.
set -euo pipefail
cd "$(dirname "$0")/../.."
d=docs/decisions/2534-macos-store-monitor-route.md
ent=clients/swift/macos/MasonMacStore/MasonMacStore.entitlements
python3 -I - "$ent" "$d" <<'PY'
import plistlib, sys
e = plistlib.load(open(sys.argv[1], 'rb'))
doc = open(sys.argv[2]).read()
assert e.get('com.apple.security.app-sandbox') is True, "no app-sandbox"
for k in e:
    assert k.startswith('com.apple.security.'), k
    assert '`' + k + '`' in doc, "undocumented entitlement " + k
PY
grep -q 'MASON_APP_STORE' clients/swift/macos/project.yml
# The self-update code is compiled out of the store flavour.
python3 -I - <<'PY'
s = open('clients/swift/Sources/MasonMonitor/App.swift').read()
a = s.index('#if !MASON_APP_STORE\n    /// The daemon has built a new monitor')
b = s.index('#endif', a)
blk = s[a:b]
for w in ('func install(', 'func relaunchInPlace(', 'static func replace('):
    assert w in blk, w
# The new monitor is installed only through `model.onInstall` (set per window since the multi-window
# change): every place that sets it must be inside an `#if !MASON_APP_STORE` branch.
stack, opened, found = [], [], 0
for line in s.splitlines():
    w = line.strip()
    if w.startswith('#if'):
        opened.append(w)
        stack.append(w == '#if !MASON_APP_STORE')
    elif w == '#else':
        stack[-1] = opened[-1] == '#if MASON_APP_STORE'
    elif w.startswith('#elseif'):
        stack[-1] = False
    elif w.startswith('#endif'):
        stack.pop(); opened.pop()
    if 'onInstall =' in w:
        found += 1
        assert any(stack), 'onInstall set in the store build: ' + w
assert found, 'onInstall is never set'
PY
bash scripts/tests/macos-testflight-workflow.sh
if command -v xcodegen >/dev/null 2>&1; then
  t=$(mktemp -d); cp -R clients/swift/macos "$t/macos"; ln -s "$PWD/clients/swift/Sources" "$t/Sources"
  ( cd "$t/macos" && xcodegen generate --spec project.yml >/dev/null ) || { echo "FAIL xcodegen"; exit 1; }
  rm -rf "$t"
else
  echo "xcodegen SKIPPED (not installed)"
fi
grep -q "^s2759.sh	" docs/exit-scripts/census.tsv
echo "OK s2759"
