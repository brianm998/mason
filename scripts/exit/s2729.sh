#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2729 exit test: a one-member batch that times out twice with no test running at both kills
# parks its member and raises no timeout alert; a two-member batch is still held.
set -uo pipefail
cd "$(dirname "$0")/../.."
mason run -- cargo test -q -p mason-daemon --test it landing_timeout:: 2>&1 | tail -15
exit "${PIPESTATUS[0]}"
