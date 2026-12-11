#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2416 (#2398): a landing exit run that stops on `not run` lines is held, not bisected; the landing
# exit suite reruns by script id and has an explicit timeout.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'fn not_run_only' crates/daemon/src/landing.rs
grep -q 'fn is_exit_runner' crates/daemon/src/suites.rs
grep -q 'fn estimate_serial_s' crates/daemon/src/exitcov.rs
awk '/^\[suite.exit-scripts-landing\]/{f=1;next} /^\[/{f=0} f&&/^timeout/{ok=1} END{exit !ok}' .mason/mason.toml
echo "s2416 ok"
