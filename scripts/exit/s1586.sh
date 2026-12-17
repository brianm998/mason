#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1586 exit test (decision 1576): cargo-only.sh answers a line from the tests the main run passed
# and runs the others with the suite's cargo arguments.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it cargo_only_reuse
cargo test -q -p mason-daemon --lib the_cargo_run_is_followed_by_the_cargo_only_scripts
cargo test -q -p mason-daemon --lib a_project_without_the_cargo_only_helper
echo "s1586 passed"
