#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2580 exit test (task #2489): the Compose Needs you question list is declared done and present.
set -euo pipefail
cd "$(dirname "$0")/../.."
block=$(awk '/^\[feature.needs-you-question-list\]/{f=1;next} /^\[/{f=0} f' clients/features.toml)
echo "$block" | grep -q '^compose = "done"'
! echo "$block" | grep -q '^platform_reason'
f=clients/compose/app/src/main/kotlin/mason/monitor/ui/Pages.kt
grep -q 'fun NeedsYouList' "$f"
grep -q 'fun NeedsYouQuestions' "$f"
grep -q '"needs_attention" -> NeedsYouList(model)' "$f"
echo "s2580 OK"
