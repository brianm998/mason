#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1711 exit test: the Swift Landing page shows nothing_landing for an empty queue, like compose.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
f=clients/swift/Sources/MonitorUI/Pages.swift
grep -q 'MascotPicture(id: "nothing_landing"' $f || { echo "FAIL: swift landing picture" >&2; exit 1; }
grep -q 'l.queue.isEmpty' $f || { echo "FAIL: swift empty-queue condition" >&2; exit 1; }
grep -rq 'MascotPicture("nothing_landing"' clients/compose/app/src/main || { echo "FAIL: compose landing picture" >&2; exit 1; }
echo "s1711 ok"
