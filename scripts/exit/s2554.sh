#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2554 exit test: a step waiting on a provider the owner paused is a Note (provider-paused),
# not stuck:host, stuck:task or stuck:long.
set -euo pipefail
cd "$(dirname "$0")/../.."
out=$(cargo test -q -p mason-core --lib -- provider_pause a_paused_provider 2>&1) || { echo "$out" >&2; exit 1; }
echo "$out" | grep -E '^test result' | tail -3
echo "s2554 OK"
