#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2213 exit test: a per-task LLM budget (#2171). A fake-claude task whose tests keep failing
# runs under a session limit and is held for the owner with exactly that many sessions
# recorded; raising the limit lets it go on; a fresh-token limit holds it the same way; the
# counting is provider-neutral. No timing assertions.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2213.md
cargo test -q -p mason-daemon --lib task_budget::
cargo test -q -p mason-daemon --test it -- task_budget::
echo "OK s2213"
