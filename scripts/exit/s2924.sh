#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2924 exit test: the Compose monitor's Home has a Hosts section of host cards with a task card per task.
set -euo pipefail
cd "$(dirname "$0")/.."/..
ui=clients/compose/app/src/main/kotlin/mason/monitor/ui
grep -q 'HostsContent(' "$ui/Pages.kt"
grep -q 'HostsSection(model)' "$ui/HostsSection.kt"
grep -q 'TaskCard(' "$ui/HostsSection.kt"
grep -q 'Hosts.cards(' "$ui/HostsSection.kt"
grep -q 'hosts:card:' "$ui/HostsSection.kt"
grep -q 'fun cards(' clients/compose/core/src/main/kotlin/mason/monitor/Hosts.kt
awk '/^\[feature\.home-hosts\]/{f=1;next} /^\[/{f=0} f && /^compose = "done"/{ok=1} END{exit !ok}' clients/features.toml
