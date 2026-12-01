#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1480 exit test (#1476): the scratch repository of the exit-scripts daemon test holds a stand-in
# for scripts/cargo-only.sh, which the daemon runs after the cargo suite's command, so the test that
# runs exit scripts beside that suite passes.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -qF '("scripts/cargo-only.sh", CARGO_ONLY_STAND_IN)' crates/daemon/tests/it/suite_builds.rs
if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
  cargo test -q -p mason-daemon --test it exit_scripts_beside_the_cargo_suite
fi
echo "s1480: the exit-scripts test's scratch repository has its cargo-only stand-in"
