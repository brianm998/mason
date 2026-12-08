#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2094 exit test: CI watch honours a landed fix of the same reusable job.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-core --lib ci_watch::
test -f docs/stages/s2094.md
echo "s2094 OK"
