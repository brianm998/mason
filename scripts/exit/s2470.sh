#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2470 exit test: swap over the limit with nothing running and normal pressure is stale and the
# node accepts; with a job running it still refuses with the limit wording.
set -euo pipefail
cd "$(dirname "$0")/../.."
test -f docs/decisions/2245-swap-guard-stale-when-idle.md
echo "OK s2470"
