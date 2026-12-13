#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2542 exit test (#2594): the release gate reads the CI of the sha. On a scratch project with a
# fake CI adapter, a sha whose runs are all green passes the gate with no --ci-override, a red
# one is refused naming the run, and an automatic start waits for a running CI without
# spending a build number. The mapping of runs to green/red/unknown runs as unit tests.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2542.md
grep -q 'Not verified' docs/stages/s2542.md
test -f docs/decisions/2317-release-gate-reads-ci.md
cargo test -q -p mason-daemon --lib ci_read::tests
cargo test -q -p mason-adapters --test github commit_runs
cargo test -q -p mason-daemon --test it release_ci_gate::exit_ -- --test-threads 1
echo "OK s2542"
