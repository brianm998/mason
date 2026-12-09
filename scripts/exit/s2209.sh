#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2209 exit test: s22's askshop fixture opts out of triage answering.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2209.md
grep -q 'answer = false' scripts/exit/s22.sh
grep -q "would answer" scripts/exit/s22.sh
! grep -q 'off by default' scripts/exit/s22.sh
bash scripts/exit/s22.sh
echo "OK s2209"
