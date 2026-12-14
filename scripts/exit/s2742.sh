#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Drive real alert ticks across two projects with fake sound and speech commands.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- notify_sounds::the_daemon_plays_the_type_sound_before_speaking --exact
# Both settings views build a picker from these family lists.
grep -q 'ForEach(.*("landed", "Landed").*id:' clients/swift/Sources/MonitorUI/SpeechSettings.swift
grep -q 'listOf(.*"landed" to "Landed".*\.forEach' clients/compose/app/src/main/kotlin/mason/monitor/ui/TopBar.kt
