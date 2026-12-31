#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2314 exit test: the Compose chat follows new content at the bottom (ChatFollow) and walks Up/Down
# through earlier messages (ChatComposer history). Runs the core tests of the two classes and fails
# if either class is missing, ran no tests, or has a failure. Needs java and gradle; skipped without
# them or when MASON_SKIP_COMPOSE is set.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
core=clients/compose/core/src
grep -q '^data class ChatFollow(' "$core/main/kotlin/mason/monitor/Chat.kt" || { echo "FAIL: no ChatFollow in core" >&2; exit 1; }
grep -q 'fun historyDown(' "$core/main/kotlin/mason/monitor/Chat.kt" || { echo "FAIL: no ChatComposer.historyDown" >&2; exit 1; }
grep -q 'chat-jump-latest' clients/compose/app/src/main/kotlin/mason/monitor/ui/ChatView.kt || { echo "FAIL: no Jump to latest button" >&2; exit 1; }
grep -q 'Key.DirectionDown' clients/compose/app/src/main/kotlin/mason/monitor/ui/ChatView.kt || { echo "FAIL: Down is not handled" >&2; exit 1; }
grep -A4 '^\[feature.chat-follow-history\]' clients/features.toml | grep -q '^compose = "done"' || { echo "FAIL: chat-follow-history is not done in Compose" >&2; exit 1; }
for c in ChatFollowTest ChatHistoryTest; do
  [ -f "$core/test/kotlin/mason/monitor/$c.kt" ] || { echo "FAIL: $c.kt is missing" >&2; exit 1; }
done
if [ -n "${MASON_SKIP_COMPOSE:-}" ] || ! command -v java >/dev/null || ! command -v gradle >/dev/null; then
  echo "s2314: compose tests skipped: needs java and gradle"; exit 0
fi
results=clients/compose/core/build/test-results/test
rm -f "$results"/TEST-mason.monitor.ChatFollowTest.xml "$results"/TEST-mason.monitor.ChatHistoryTest.xml
(cd clients/compose && gradle --no-daemon --console=plain :core:test --tests 'mason.monitor.ChatFollowTest' --tests 'mason.monitor.ChatHistoryTest')
for c in ChatFollowTest ChatHistoryTest; do
  x="$results/TEST-mason.monitor.$c.xml"
  [ -f "$x" ] || { echo "FAIL: $c did not run" >&2; exit 1; }
  python3 -I -c '
import sys, xml.etree.ElementTree as ET
s = ET.parse(sys.argv[1]).getroot()
n = int(s.get("tests", 0))
bad = int(s.get("failures", 0)) + int(s.get("errors", 0))
skipped = int(s.get("skipped", 0))
if n == 0 or bad or skipped:
    sys.exit("FAIL: %s: %d tests, %d red, %d skipped" % (s.get("name"), n, bad, skipped))
print("%s: %d tests green" % (s.get("name"), n))
' "$x"
done
echo "s2314: all checks passed"
