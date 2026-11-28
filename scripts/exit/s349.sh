#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s349 exit test, changed by #1273: aging is gone. An older task goes first however far along a
# younger one is, and a landing goes before both.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-scheduler --lib -- rank::tests::an_older_normal_task_beats_a_newer_normal_task_further_along
cargo test -q -p mason-scheduler --test properties -- an_older_task_goes_first_however_far_along
echo "s349 OK"
