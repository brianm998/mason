#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Task #2334: Android Home shows the mini task graph; the condensed strip is gone.
set -eu
cd "$(dirname "$0")/../.."
if grep -n 'GraphStrip(' clients/compose/android/src/main/kotlin/mason/android/ui/PhoneScreens.kt; then
  echo "PhoneScreens.kt still calls GraphStrip(" >&2; exit 1
fi
if grep -rn 'TaskGraphStrip' clients/compose/core/src/main; then
  echo "compose core still defines TaskGraphStrip" >&2; exit 1
fi
grep -q 'MiniTaskGraph(' clients/compose/android/src/main/kotlin/mason/android/ui/PhoneScreens.kt
