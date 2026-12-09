#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2156 exit test: build tags in the update channel and the version script, and the checklist.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib release::
bash scripts/tests/release-version.sh
f=docs/releases/pilots/mason.md
test -f "$f"
for w in "setup session" "class C" ".mason/release.toml" "secrets check" "step markers" \
  "v{version}-{build}" "APPLE_CERTIFICATE_P12_BASE64" "MINISIGN_SECRET_KEY" "ios-testflight" \
  "dry run" "real build" "Publish the draft" "PINNED_PUBKEY"; do
  grep -q -- "$w" "$f" || { echo "checklist lacks: $w"; exit 1; }
done
echo "OK s2156"
