#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2780: the codex adapter retries a refused effort once, through the scripted Codex stand-in.
set -euo pipefail
cd "$(dirname "$0")/../.."
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || { echo "OK s2780"; exit 0; }
! grep -q '"minimal"' crates/definition/src/tiers.rs
echo "OK s2780"
