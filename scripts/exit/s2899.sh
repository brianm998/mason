#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2899 exit test: the in-flight cap in Settings (#2839).
#  1. The daemon's settings answer carries in_flight (cap, taking_slots, held).
#  2. The MonitorCore settings tests parse it and build the save bodies.
#  3. features.toml lists settings-in-flight-cap as done for swift.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

cargo test -p mason-daemon --test it -- settings_in_flight

if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter 'SettingsModelTests'
else
  echo "swift not run here" >&2
fi

python3 -I - <<'PY'
import tomllib
t = tomllib.load(open("clients/features.toml", "rb"))
f = t["feature"]["settings-in-flight-cap"]
assert f["swift"] == "done", f
print("feature row ok")
PY
bash scripts/check-spdx.sh
echo "s2899 ok"
