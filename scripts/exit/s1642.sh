#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1642 exit test: pause the only provider account, a task waits with "paused", resume it, and
# the task lands. Also: the CLI and HTTP pause and resume, a running session finishes while paused,
# and a timed pause ends by itself. Real daemons with the fake agent; no network.
set -euo pipefail
cd "$(dirname "$0")/../.."

echo "== provider pause and resume"
out=$(cargo test -q -p mason-daemon --test it provider_pause 2>&1) || { echo "$out" >&2; echo "FAILED: provider pause" >&2; exit 1; }
echo "$out" | grep -E '^test result' | tail -1
out=$(cargo test -q -p mason-daemon --test holds the_owner_can_hold_an_account_by_hand_and_release_it 2>&1) || { echo "$out" >&2; echo "FAILED: hold by hand" >&2; exit 1; }
echo "$out" | grep -E '^test result' | tail -1

echo "s1642 OK"
