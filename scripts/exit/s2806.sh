#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2806 exit test: the Swift Needs you block shows an owner-action task's steps (decision 2562).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q 'hasOwnerAction' clients/swift/Sources/MonitorUI/Pages.swift
grep -q 'needs-you:open-checklist:' clients/swift/Sources/MonitorUI/Pages.swift
awk '/^\[feature\.owner-action-needs-you\]/{f=1;next} /^\[/{f=0} f&&/^swift *= *"done"/{ok=1} END{exit !ok}' clients/features.toml
echo "OK s2806"
