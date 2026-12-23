#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2744 exit test: Home's Hosts section draws one card per host with a task card per task.
set -euo pipefail
cd "$(dirname "$0")/.."/..
f=clients/swift/Sources/MonitorUI/HostsSection.swift
grep -q 'TaskCard(' "$f"
grep -q 'Hosts.cards(' "$f"
grep -q 'hosts:card:' "$f"
grep -q 'func cards(' clients/swift/Sources/MonitorCore/Hosts.swift
# s1174's greps still hold.
grep -q 'struct HostsSection' "$f"
grep -q 'enum Hosts' clients/swift/Sources/MonitorCore/Hosts.swift
# Home draws it through HostsContent, which the Hosts page shares (#3056).
grep -q 'HostsContent(model: model, compact: compact)' clients/swift/Sources/MonitorUI/Pages.swift
grep -q 'HostsSection(model: model, compact: compact)' clients/swift/Sources/MonitorUI/HostsPage.swift
grep -q 'feature.home-hosts' clients/features.toml
