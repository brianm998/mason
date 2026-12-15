#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2809 exit test (#2804): a release gate that reads a base head red only because a job never got
# a runner asks for one rerun of its failed jobs and says it is waiting; a second infrastructure
# red or a real failure stays red; a `gh` owner step without -R is refused.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2809.md
grep -q 'Not verified' docs/stages/s2809.md
test -f docs/decisions/2565-rerun-infra-red-base-ci.md
cargo test -q -p mason-daemon --lib ci_read::tests
cargo test -q -p mason-daemon --lib ownersteps::tests
cargo test -q -p mason-daemon --test it release_ci_rerun::exit_ -- --test-threads 1
echo "OK s2809"
