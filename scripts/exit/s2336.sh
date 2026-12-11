#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2336 exit test: macos-dmg.sh ad-hoc signs the app when SIGN_APP is unset (script text check;
# a real dmg build is too slow for an exit script).
set -euo pipefail
cd "$(dirname "$0")/../.."
f=scripts/package/macos-dmg.sh
grep -q 'if \[ -z "${SIGN_APP:-}" \]' "$f"
grep -q 'codesign --force --deep --sign - "\$app"' "$f"
grep -q 'codesign --verify --deep --strict "\$app"' "$f"
a=$(grep -n 'sign - "\$app"' "$f" | cut -d: -f1); h=$(grep -n 'hdiutil create' "$f" | cut -d: -f1)
[ "$a" -lt "$h" ]
bash -n "$f"
echo "OK s2336"
