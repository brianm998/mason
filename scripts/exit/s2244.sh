#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2244 exit test: `mason task submit` hands a pushed branch to the pipeline. The integration test
# registers a fixture project with a bare remote, pushes a branch to it, runs the real
# `mason task submit` against a real masond and checks the task is at the test step with that
# branch; the others cover landing, the workflow hold and the refusals.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2244.md
cargo test -q -p mason-pipeline submit::
cargo test -q -p mason-daemon --lib submit::
cargo test -q -p mason-daemon --test it submit_branch::
cargo test -q -p mason-definition filing::
echo "OK s2244"
