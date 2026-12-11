#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2354 exit test: slowdown eval cases. `mason prompts eval --step slowdown` knows the step and
# has a --dry-run listing that prints each case's window and expected cause; the grader scores
# start, size, work, cause and confidence separately (a right start with the wrong cause fails on
# the cause) and the leak check flags dates after the window; every case file in the repository
# loads (the lib tests below read .mason/evals/slowdown/*.toml, whatever is there).
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '"slowdown"' crates/daemon/src/prompts_eval.rs
grep -q -- '--dry-run' crates/cli/src/prompts.rs
grep -q 'eval capture' crates/cli/src/prompts.rs
[ -z "$(git ls-files .mason/evals | grep -v -e '/slowdown/.*\.toml$' -e '/diagnose/.*\.toml$' -e '/review/.*\.toml$' -e '/explore/.*\.toml$' || true)" ]
if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
  cargo test -q -p mason-daemon --lib prompts_eval
  cargo test -q -p mason-daemon --lib slowcapture
fi
echo "s2354: ok"
