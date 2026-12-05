#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1675 exit test: every release template passes the checker, and a deliberately broken
# copy (a step that creates a release) fails it. actionlint runs only if installed.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT

for n in cli-multi-os macos-app macos-appstore ios-testflight android-firebase compose-desktop; do
  [ -f "templates/release/$n.yml" ] || { echo "missing templates/release/$n.yml" >&2; exit 1; }
done
[ -f templates/release/script-train.toml ] || { echo "missing script-train.toml" >&2; exit 1; }

python3 -I scripts/tests/release_templates.py templates/release/*.yml templates/release/*.toml

cp templates/release/cli-multi-os.* "$tmp/"
sed -i.bak 's/gh release upload/gh release create/' "$tmp/cli-multi-os.yml"
rm -f "$tmp/cli-multi-os.yml.bak"
if python3 -I scripts/tests/release_templates.py "$tmp/cli-multi-os.yml" 2>"$tmp/err"; then
  echo "checker accepted a template that creates a release" >&2; exit 1
fi
grep -q 'release create' "$tmp/err" || { echo "checker failed for the wrong reason" >&2; cat "$tmp/err" >&2; exit 1; }
bash scripts/check-spdx.sh
echo "s1675 OK"
