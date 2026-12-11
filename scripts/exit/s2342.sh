#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2342 exit test: Info.plist allows landscape on iPhone and portrait on iPad, and RootChoice
# chooses by idiom and width, not the size class alone.
set -euo pipefail
cd "$(dirname "$0")/../.."
plist=clients/swift/ios/MasonIOS/Info.plist
python3 - "$plist" <<'PY'
import plistlib, sys
raw = open(sys.argv[1], 'rb').read().replace(b'$(', b'(')
d = plistlib.loads(raw)
phone = d["UISupportedInterfaceOrientations"]
pad = d["UISupportedInterfaceOrientations~ipad"]
assert "UIInterfaceOrientationLandscapeLeft" in phone and "UIInterfaceOrientationLandscapeRight" in phone, phone
assert "UIInterfaceOrientationPortraitUpsideDown" not in phone, phone
assert "UIInterfaceOrientationPortrait" in pad, pad
PY
f=clients/swift/Sources/MonitorCore/RootChoice.swift
grep -q 'choose(idiom:' "$f"
if grep -q 'choose(regularWidth' "$f" clients/swift/ios/MasonIOS/MasonIOSApp.swift; then echo 'RootChoice still takes regularWidth'; exit 1; fi
echo "s2342 OK"
