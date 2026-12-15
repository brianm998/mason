#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2842 exit test: Create's reason names the owner's confirmation, not the agent (decision 2598).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2842.md
if grep -rn "The agent has not confirmed the brief yet" clients/; then
  echo "FAIL s2842: old wording still under clients/"
  exit 1
fi
grep -q "Waiting for you to confirm the brief in the chat." clients/swift/Sources/MonitorCore/NewProject.swift
grep -q "Waiting for you to confirm the brief in the chat." clients/compose/core/src/main/kotlin/mason/monitor/NewProject.kt
grep -q "createReasonNeedsOwner" clients/swift/Sources/MonitorUI/NewProjectWindow.swift
grep -q "createReasonNeedsOwner" clients/compose/app/src/main/kotlin/mason/monitor/ui/NewProjectWindow.kt
echo "OK s2842"
