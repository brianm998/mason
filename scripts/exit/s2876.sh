#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2876 exit test: a lone task fills a max_size = 1 batch and the CI-wait worlds use it.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --test it -- --exact landing_solo_batch::a_lone_task_fills_a_max_size_one_batch_and_lands_inside_the_window
echo "OK s2876"
