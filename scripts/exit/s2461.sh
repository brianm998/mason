#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2461 exit test: an owner's answer to a card files its ticket past the self-task weekly cap and
# opens the session; triage's and the clock's answers stay held; a compound that fails part-way
# names what ran and keeps the refusal on the card. Real daemon, fake agent.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2461.md
cargo test -q -p mason-daemon --test it owner_filing_cap::
cargo test -q -p mason-daemon --lib -- diagnose::tests::a_compound_refusal
echo "s2461: ok"
