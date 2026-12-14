#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2780: the codex adapter retries a refused effort once, through the scripted Codex stand-in.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2780.md
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || { echo "OK s2780"; exit 0; }
! grep -q '"minimal"' crates/definition/src/tiers.rs
cargo test -p mason-adapters --test codex -- a_refused_effort a_supported_effort a_second_refusal
cargo test -p mason-adapters --lib -- refused_effort the_efforts_are_the_current
echo "OK s2780"
