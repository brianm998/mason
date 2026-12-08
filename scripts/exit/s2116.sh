#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2116 exit test: a takeover with a held check, a replayed check and an abandoned batch is
# listed by `mason update --history` and `--show`, each counted once, and the cost record's
# unit tests (fake clock) pass.
set -uo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it a_takeover_with_a_held_check_a_replay_and_an_abandoned_batch_is_listed_once_each || exit 1
cargo test -q -p mason-daemon --lib takeover_cost
