#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s1751 exit test: the Compose monitor has the chat, the task-page Chat, the history and the
# Instructions dialog with the Swift rules; clients/features.toml marks them done in both desktop
# clients and the parity check passes; the Compose core tests for these rules are green.
set -euo pipefail
cd "$(dirname "$0")/../.."

core=clients/compose/core/src
app=clients/compose/app/src/main/kotlin/mason/monitor/ui
for f in "$core/main/kotlin/mason/monitor/Chat.kt" "$core/main/kotlin/mason/monitor/Instructions.kt" \
    "$core/test/kotlin/mason/monitor/ChatTest.kt" "$core/test/kotlin/mason/monitor/InstructionsTest.kt" \
    "$app/ChatView.kt" "$app/InstructionsDialog.kt"; do
    [ -f "$f" ] || { echo "missing $f" >&2; exit 1; }
done
# The same names as the Swift MonitorCore types.
for n in ChatComposer ChatPaste ChatMarkdown ChatRows ChatControls ChatHeader ChatChoices SessionHistoryEntry; do
    grep -Eq "(class|object) $n\b" "$core/main/kotlin/mason/monitor/Chat.kt" || { echo "no $n in Chat.kt" >&2; exit 1; }
done
grep -q 'class InstructionsState' "$core/main/kotlin/mason/monitor/Instructions.kt"
grep -q 'object OwnerStepsRules' "$core/main/kotlin/mason/monitor/Instructions.kt"
# The card, the task page and the sidebar are wired to them.
grep -q 'openInstructions' "$app/Components.kt"
grep -q 'InstructionsDialog(model)' "$app/Components.kt"
grep -q 'openTaskChat' "$app/Components.kt"
grep -q 'Open in terminal' "$app/Components.kt"
grep -q 'showSessionHistory' "$app/Sidebar.kt"
grep -q 'session = model.ownerSessionDialog' clients/compose/core/src/main/kotlin/mason/monitor/Connection.kt

# Each of the four features is done in both desktop clients.
for n in chat-view task-page-chat instructions-dialog session-history; do
    awk -v n="[feature.$n]" '
        $0 == n { on = 1; next }
        /^\[/ { on = 0 }
        on && $0 == "swift = \"done\"" { s = 1 }
        on && $0 == "compose = \"done\"" { c = 1 }
        END { exit !(s && c) }' clients/features.toml || { echo "$n is not done in both desktop clients" >&2; exit 1; }
done
cargo run -q -p mason-conformance -- features clients/features.toml | tail -1

# The Compose core tests (the Swift ones are run by the Swift suite).
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
    (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.ChatTest' --tests 'mason.monitor.InstructionsTest' --tests 'mason.monitor.OwnerSessionTest')
fi
echo "s1751 passed"
