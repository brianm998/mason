#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 2118 exit test: the exit-scripts-beside-cargo test passes with a short env_retry.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it suite_builds::exit_scripts_beside_the_cargo_suite_are_told_its_tests_ran
echo "s2118 OK"
