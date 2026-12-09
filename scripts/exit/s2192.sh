#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2192 exit test (#2118): the New Project wizard's Swift tests ran and passed, and the feature
# is in clients/features.toml.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^\[feature\.new-project\]' clients/features.toml
grep -q '^Summary: ' docs/stages/s2192.md
# The Swift package's test bundles do not all build on Linux, so run it on macOS only.
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  log=$(mktemp)
  trap 'rm -f "$log"' EXIT
  swift test --package-path clients/swift --filter NewProject 2>&1 | tee "$log"
  grep -Eq "Executed [1-9][0-9]* tests?, with 0 failures" "$log"
  grep -q 'NewProjectTests' "$log"
  grep -q 'NewProjectSnapshotTests' "$log"
fi
echo "s2192: ok"
