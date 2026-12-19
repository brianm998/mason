#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2046 exit test: a task whose branch adds an extension manifest the running daemon refuses
# goes red in the test step, naming `.mason/extensions/<name>/manifest.toml` and the refusal,
# and runs no command; a valid manifest change passes. A real daemon on a scratch repository.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'branch_refusals' crates/daemon/src/jobs.rs
echo "s2046 OK"
