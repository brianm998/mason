#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2186 exit test: exit scripts beside the cargo suite are told its tests ran, and a step that
# holds the suite's slots runs a fallback under that hold instead of queuing again (#2163).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it suite_builds::exit_scripts_beside_the_cargo_suite_are_told_its_tests_ran
echo "s2186 ok"
