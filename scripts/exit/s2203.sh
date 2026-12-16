#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2203 exit test: a change that only adds its own stage/decision/exit files does not add the
# smoke set (#2158). Checks the rule and the step note are wired; the cargo tests of
# crates/daemon/tests/it/new_docs_no_smoke.rs run in the test step.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^Summary: ' docs/stages/s2203.md
grep -q 'pub fn only_new_own_files' crates/daemon/src/scope.rs
grep -q 'only new stage/exit files changed; smoke set not added' crates/daemon/src/suites.rs
test -f crates/daemon/tests/it/new_docs_no_smoke.rs
grep -Fxq 'mason_it_modules::it_modules!();' crates/daemon/tests/it/main.rs
echo "OK s2203"
