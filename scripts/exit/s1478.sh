#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 1478 exit test: a cargo run beside exit scripts is not red for want of scripts/cargo-only.sh.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --lib a_project_without_the_cargo_only_helper
cargo test -p mason-daemon --lib the_cargo_run_is_followed_by_the_cargo_only_scripts
cargo test -p mason-daemon --test it suite_builds::exit_scripts_beside_the_cargo_suite
echo "s1478 OK"
