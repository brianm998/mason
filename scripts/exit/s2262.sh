#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2262 exit test: the Compose task graph card fit (#2214). Runs the core geometry tests with Gradle:
# fixed gaps (12 / 20) at every size and orientation, an arc's top at most 14 above its lane, 5 dp
# under the bar, the title may drop to no lines. No timing assertions.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2262.md
if [ -n "${MASON_SKIP_COMPOSE:-}" ] || ! command -v gradle >/dev/null; then
  echo "== (Compose test skipped: MASON_SKIP_COMPOSE is set or gradle is missing)"
else
  (cd clients/compose && gradle --console=plain :core:test --tests 'mason.monitor.TaskGraphGeometryTest')
fi
echo "OK s2262"
