#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1790 exit test (decision 1780): release accounting. A scratch project has one public build and
# one later draft; three tasks land after it (one docs-only), two tasks are in flight and one waits
# on a decision card. The view reports 2 landed since the build, the right number since the public
# release, 2 in flight and 1 waiting, each by task id. Outcomes only, no timing assertions.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^Summary: ' docs/stages/s1790.md
cargo test -q -p mason-releases --test accounting
cargo test -q -p mason-daemon --test it release_accounting::
echo "s1790 OK"
