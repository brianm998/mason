#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2936: a fake-host red batch of four tasks with one culprit shows finding_cause with split runs
# "k of ~K" that never pass K, then the culprit is parked and the rest land. The cargo tests
# drive the real daemon, git and the landing views; a cargo test cannot also read
# `mason landing`, so the CLI's own lines are checked in the unit tests of the daemon.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2936.md
cargo test -q -p mason-daemon --test it landing_progress::
cargo test -q -p mason-landing bisect_never_runs_more_than_its_bound
cargo test -q -p mason-daemon --lib batch_progress::
cargo test -q -p mason-pipeline landing_progress_tests::
echo "OK s2936"
