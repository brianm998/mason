#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- --exact nested_cargo_env::removals_list_only_the_test_variables nested_cargo_env::stripping_marks_each_variable_removed
cargo test -q -p mason-adapters --test smoke -- --exact nested_cargo_env_removals_list_only_the_test_variables
