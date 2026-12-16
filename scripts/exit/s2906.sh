#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2906 exit test: a stuck fake-host queue with one urgent task raises exactly one testing
# pause suggestion card.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2906.md
cargo test -q -p mason-daemon --test it -- testing_pause_suggest::a_stuck_queue_with_an_urgent_task_raises_one_card_once --exact
echo "OK s2906"
