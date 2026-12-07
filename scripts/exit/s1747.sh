#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1747 exit test: a task with a 150-character title has its body edited and the title stays.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- a_body_only_edit_of_a_long_titled_task
echo "s1747 passed"
