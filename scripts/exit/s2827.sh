#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2827 exit test (#2525): a project declares its release schedule in .mason/release.toml
# ([train.schedule], with every_days), a registration table replaces it or switches it off, and
# the repository's schedule stays inert until a build has ended ready.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2827.md
grep -q 'Not verified' docs/stages/s2827.md
test -f docs/decisions/2583-release-schedule-in-repository.md
cargo test -q -p mason-core release_auto::tests
cargo test -q -p mason-releases train_schedule
cargo test -q -p mason-daemon --lib a_release_schedule_reads_its_triggers
cargo test -q -p mason-daemon --test it release_repo_schedule::exit_ -- --test-threads 1
echo "OK s2827"
