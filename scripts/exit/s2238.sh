#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2238 exit test: a suite's build is counted. A fixture build echoes five `Compiling` lines
# before its tests; the step's record has a build sub-count of 5 before the first test is
# counted, the usual total is offered from past builds, and a cached build shows none.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-core buildcount::
cargo test -q -p mason-core a_building_check_says_how_many_units_are_built
cargo test -q -p mason-daemon --test it build_count::
echo "s2238: build counting green"
