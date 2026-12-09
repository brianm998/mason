#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2177 exit test: the Compose monitor has the Landed page and the adjusted task graph.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2177.md
grep -q 'data object Landed' clients/compose/core/src/main/kotlin/mason/monitor/Navigation.kt
grep -q 'ViewKind.LANDED' clients/compose/core/src/main/kotlin/mason/monitor/Connection.kt
grep -q 'fun LandedPage' clients/compose/app/src/main/kotlin/mason/monitor/ui/LandedPage.kt
grep -q 'fun bandLabelRect' clients/compose/core/src/main/kotlin/mason/monitor/TaskGraphGeometry.kt
echo "OK s2177"
