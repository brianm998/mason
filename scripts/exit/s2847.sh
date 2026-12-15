#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2847 exit test (#2708): the Swift New Project design mode builds and its MonitorCore tests pass,
# and clients/features.toml has [feature.new-project-design] with swift = "done".
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2847.md
grep -q 'Not verified' docs/stages/s2847.md
python3 -I - <<'PY'
import tomllib
f = tomllib.load(open("clients/features.toml", "rb"))["feature"]["new-project-design"]
assert f["swift"] == "done", f
assert f["compose"] == "todo" and f.get("platform_reason"), f
PY
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter 'MonitorCoreTests.NewProjectTests'
fi
echo "OK s2847"
