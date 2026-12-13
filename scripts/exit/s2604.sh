#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2604 exit test (#2579): with a provider paused, a task whose chosen account is the paused one
# starts its step on the accepting provider; with both paused it waits and shows on the paused
# provider's card. Real daemons with the fake agent and fake projects; no network.
set -euo pipefail
cd "$(dirname "$0")/../.."

echo "== pause moves the step"
out=$(cargo test -q -p mason-daemon --test it provider_pause_moves 2>&1) || { echo "$out" >&2; echo "FAILED: provider_pause_moves" >&2; exit 1; }
echo "$out" | grep -E '^test result' | tail -1
echo "s2604 OK"
