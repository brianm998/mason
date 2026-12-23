#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2449 exit test (task #2488): the Needs you question list is declared and present in the Swift sources.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^\[feature.needs-you-question-list\]' clients/features.toml
# Read into a variable: piped to `grep -q`, awk can die of SIGPIPE and fail the script under pipefail.
table=$(awk '/^\[feature.needs-you-question-list\]/{f=1;next} /^\[/{f=0} f' clients/features.toml)
grep -q '^swift = "done"' <<< "$table"
# Compose has it since e83ab10816, so the desktop `platform_reason` went; Android still says why not.
grep -q '^compose = "done"' <<< "$table"
grep -q '^android = "done"' <<< "$table" || grep -q '^android_reason' <<< "$table"
grep -q 'struct NeedsYouList' clients/swift/Sources/MonitorUI/Pages.swift
grep -q 'case "needs_attention":' clients/swift/Sources/MonitorUI/Pages.swift
grep -q 'NeedsYouQuestions(model: model, items: attention)' clients/swift/Sources/MonitorUI/Pages.swift
echo "s2449 OK"
