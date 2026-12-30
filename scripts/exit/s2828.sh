#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The Compose Home redesign and its two client parity entries.
set -euo pipefail
cd "$(dirname "$0")/../.."

pages=clients/compose/app/src/main/kotlin/mason/monitor/ui/Pages.kt
home=$(awk '/^fun HomePage\(/{in_home=1} in_home{print} in_home && /^}/{exit}' "$pages")
for id in home:needs-you home:open-landing; do
    grep -qF "testTag(\"$id\")" <<<"$home"
done
if grep -Eq 'NeedsYouQuestions\(|"Active models"|GitHubSection\(' <<<"$home" ||
    grep -qF 'Commands with no task' "$pages"; then
    echo "Home or Compilation still renders a removed section" >&2
    exit 1
fi
for feature in home-needs-you-button home-landing-preview; do
    # #4287: Home's Landing preview is Swift-first; until Compose follows it may be a recorded "todo".
    awk -v table="[feature.$feature]" '
        $0 == table { in_feature=1; next }
        /^\[/ { in_feature=0 }
        in_feature && /^compose = "done"$/ { done=1 }
        in_feature && table == "[feature.home-landing-preview]" && /^platform_reason = "./ { done=1 }
        END { exit !done }
    ' clients/features.toml
done
echo "s2828 OK"
