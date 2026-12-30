#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2327 exit test: the Compose chat has choices cards and Tab-to-use suggestions, and the feature
# table says so.
set -euo pipefail
cd "$(dirname "$0")/../.."
section() { awk '/^\[feature\.chat-choices\]/{f=1;next} /^\[/{f=0} f' clients/features.toml; }
section | grep -q '^compose = "done"'
if section | grep -q '^compose_reason'; then
  echo "chat-choices still has a compose_reason" >&2
  exit 1
fi
test -f clients/compose/core/src/test/kotlin/mason/monitor/ChatChoicesTest.kt
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.ChatChoicesTest')
  r=clients/compose/core/build/test-results/test/TEST-mason.monitor.ChatChoicesTest.xml
  grep -q 'tests="7"' "$r"
  ! grep -q '<failure' "$r"
fi
