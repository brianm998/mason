#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2848 exit test: the Compose Needs you block shows an owner-action task's steps and Open checklist.
set -euo pipefail
cd "$(dirname "$0")/../.."

f=clients/compose/app/src/main/kotlin/mason/monitor/ui/Pages.kt
awk '/^fun NeedsYouQuestions/,/^}/' "$f" | grep -q 'owner_action'
grep -q 'needs-you:open-checklist:' "$f"
awk '/^\[feature.owner-action-needs-you\]/{f=1;next} /^\[/{f=0} f' clients/features.toml | grep -q '^compose = "done"'
echo "OK s2848"
