#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1365 exit test: stage note, decision and the recording assertions exist (grep only).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^Summary: ' docs/stages/s1365.md
test -f docs/decisions/1355-floor-build-here-assert-the-build.md
grep -q 'fn the_floor_builds_here_while_the_switch_says_github_and_lands' crates/daemon/tests/it/landing_floor.rs
grep -q -e '-floor-' crates/daemon/tests/it/landing_floor.rs
grep -q 'fn recording_github' crates/daemon/tests/it/landing.rs
echo ok
