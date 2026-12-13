#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2561 exit test: the Compose monitor's Always allow, confirmation and Settings > Approvals are in
# place and features.toml says compose is done (the Kotlin tests run in the compose-clients suite).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
awk '/^\[feature.standing-approval\]/{f=1;next} /^\[/{f=0} f && /^compose = "done"/{ok=1} END{exit !ok}' clients/features.toml
grep -q 'fun setStandingApproval' clients/compose/core/src/main/kotlin/mason/monitor/Model.kt
grep -q 'fun clearStandingApproval' clients/compose/core/src/main/kotlin/mason/monitor/Model.kt
grep -q 'Settings > Approvals' clients/compose/core/src/main/kotlin/mason/monitor/StandingApproval.kt
grep -q 'detail:\$task:always-allow' clients/compose/app/src/main/kotlin/mason/monitor/ui/Components.kt
grep -q 'settings:approvals:\${grant.project}:off' clients/compose/app/src/main/kotlin/mason/monitor/ui/Components.kt
grep -q 'Section("Approvals")' clients/compose/app/src/main/kotlin/mason/monitor/ui/Pages.kt
echo "s2561 passed"
