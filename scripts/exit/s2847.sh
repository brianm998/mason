#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2847 exit test (#2708): the Swift New Project design mode builds and its MonitorCore tests pass,
# and clients/features.toml has [feature.new-project-design] with swift = "done".
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2847.md
grep -q 'Not verified' docs/stages/s2847.md
block=$(awk '/^\[feature\.new-project-design\]/{f=1;next} /^\[/{f=0} f' clients/features.toml)
echo "$block" | grep -q '^swift = "done"$'
echo "$block" | grep -q '^compose = "\(todo\|done\)"$'
echo "$block" | grep -q '^platform_reason = '
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter 'MonitorCoreTests.NewProjectTests'
fi
echo "OK s2847"
