#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The Swift Home redesign and the Landing preview's parity entry.
set -euo pipefail
cd "$(dirname "$0")/../.."

pages=clients/swift/Sources/MonitorUI/Pages.swift
home=$(awk '/^struct HomePage:/{in_home=1} in_home{print} in_home && /^}/{exit}' "$pages")
for id in home:needs-you home:open-landing; do
    grep -qF "\"$id\"" <<<"$home"
done
if grep -Eq 'NeedsYouQuestions\(|"Active models"|GitHubSection\(' <<<"$home" ||
    grep -qF 'Commands with no task' "$pages"; then
    echo "Home or Compilation still renders a removed section" >&2
    exit 1
fi
awk '
    /ForEach\(model.home\?\.stages/ { stage=NR }
    /section\("Task graph"/ { graph=NR }
    END { exit !(stage && graph && stage < graph) }
' <<<"$home"
awk '
    /^\[feature.home-landing-preview\]$/ { in_preview=1; next }
    /^\[/ { in_preview=0 }
    in_preview && /^swift = "done"$/ { done=1 }
    END { exit !done }
' clients/features.toml
echo "s2743 OK"
