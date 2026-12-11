#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2319 exit test (task 2266, decision 2094): the Swift chat's choices card and Tab suggestion.
# Runs the MonitorCore tests of the choices row, the suggestion and Tab, and fails if any is
# missing or red; checks the feature entry. Nothing is shown on screen.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2319.md
awk '/^\[feature\.chat-choices\]/{f=1;next} /^\[/{f=0} f && /^swift = "done"/{ok=1} END{exit !ok}' clients/features.toml \
  || { echo "FAILED: [feature.chat-choices] swift = done missing" >&2; exit 1; }

tests="testReadMetaParsesChoicesAndSuggestion testChoicesRowsCarryTheFirstOwnerRowAfterThemAndSuggestionsAreNotRows testTheCurrentSuggestionPrefersTheRowThenTheRecommendedLabel testOnlyTheLatestUnansweredCardTakesClicks testTabFillsAnEmptyDraftAndLeavesATypedOneAlone testChoosingAnOptionWhileWorkingQueuesItWithTheCard"
for t in $tests; do grep -q "func $t" clients/swift/Tests/MonitorCoreTests/ChatTests.swift || { echo "FAILED: $t is missing" >&2; exit 1; }; done

if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  log=$(mktemp /tmp/mason-s2319.XXXXXX); trap 'rm -f "$log"' EXIT
  filter=$(for t in $tests; do printf 'ChatTests/%s|' "$t"; done); filter=${filter%|}
  swift test --package-path clients/swift --filter "$filter" >"$log" 2>&1 || { tail -40 "$log" >&2; echo "FAILED: swift test" >&2; exit 1; }
  for t in $tests; do grep -q "ChatTests $t.*passed\|$t.*passed" "$log" || { echo "FAILED: $t did not pass" >&2; tail -20 "$log" >&2; exit 1; }; done
else
  echo "swift not run here" >&2
fi
echo "OK s2319"
