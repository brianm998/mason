#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2072 exit test (#1699): a train builds by itself. On a scratch project with an origin and the
# fake provider, a simulated clock is driven through a nightly build and a drain build: exactly
# two builds, triggers "nightly" and "drained", never public; a failed build is held until
# something lands. The pure rules (nightly once a night with a catch-up window, drain settle
# and gap, nothing new, outlook strings) run as unit tests.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2072.md
grep -q 'Not verified' docs/stages/s2072.md
test -f docs/decisions/1847-release-auto-builds.md
cargo test -q -p mason-core release_auto::tests
cargo test -q -p mason-daemon --lib a_release_schedule_reads_its_triggers
cargo test -q -p mason-daemon --test it release_auto::exit_ -- --test-threads 1
echo "OK s2072"
