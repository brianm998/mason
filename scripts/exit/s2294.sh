#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2294 exit test: the Swift chat follows new content at the bottom (ChatFollow), offers Jump to
# latest when scrolled up, and Up/Down walk the composer's history. Runs the MonitorCore
# ChatFollow and composer-history tests and the offscreen Jump to latest snapshot, and fails if
# any of them is missing or red. Skipped where there is no Swift on macOS.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'struct ChatFollow' clients/swift/Sources/MonitorCore/Chat.swift
grep -q 'chat-jump-latest' clients/swift/Sources/MonitorUI/ChatView.swift
grep -q 'onKeyPress(.downArrow' clients/swift/Sources/MonitorUI/ChatView.swift
grep -q '^\[feature.chat-follow-history\]' clients/features.toml
if ! command -v swift >/dev/null 2>&1; then echo "s2294: swift missing, skipped"; exit 0; fi
if [ "$(uname -s)" != Darwin ] || [ -n "${MASON_SKIP_SWIFT:-}" ]; then echo "s2294: not macOS (SwiftUI), skipped"; exit 0; fi
tests=(
  testChatFollowScrollsOnAChangeWhilePinned
  testChatFollowStaysPinnedWhenContentJumpsByMoreThanAScreen
  testChatFollowUnpinsWhenTheOwnerScrollsUpAndRepinsNearTheBottom
  testChatFollowSentAndJumpedPinAndScroll
  testHistoryUpWalksBackNewestFirstAndDownReturnsToAnEmptyDraft
  testAnEditedRecalledDraftIgnoresUpAndDown
  testHistoryComesFromTheTranscriptSoItWorksAfterAReopen
  testHistoryCollapsesConsecutiveDuplicatesAndIncludesTheQueue
  testJumpToLatestShowsOnlyWhenScrolledUp
)
filter=$(IFS='|'; echo "${tests[*]}")
log=$(mktemp)
trap 'rm -f "$log"' EXIT
if ! (cd clients/swift && swift test --filter "$filter") >"$log" 2>&1; then
  grep -E 'error:|failed' "$log" | head -40 >&2
  exit 1
fi
for t in "${tests[@]}"; do
  if ! grep -qE "Test Case '.*[ .]$t\]?' passed" "$log"; then
    echo "s2294: $t did not run and pass" >&2
    tail -20 "$log" >&2
    exit 1
  fi
done
echo "s2294: ok (${#tests[@]} tests passed)"
