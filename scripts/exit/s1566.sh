#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1566 exit test (#1568): with a real daemon over real git, the queued tasks' planned groups
# match the batches that then form; a debt is listed with its project and state, a waiver with
# a reason takes it off the list, and the batch history still lists the batches.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- landing_cards::
cargo test -q -p mason-landing --lib -- plan::tests::planned_groups
cargo test -q -p mason-daemon --lib -- landing_card_tests
cargo test -q -p mason-store --test store -- a_waived_debt batch_pages
echo "s1566 passed"
