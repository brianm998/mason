#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2727 exit test: a task a landing split blamed runs the suite whole in its next test step,
# and its note says "run whole: landing batch". Real daemon, scratch project.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- blamed_whole::
cargo test -q -p mason-daemon --lib -- blamed_whole::
echo "s2727 passed"
