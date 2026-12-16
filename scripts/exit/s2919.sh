#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 2919 exit test: features.toml selects only the conformance check, and the Android and iOS
# unit suites are selected by their own paths.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-conformance --test ci_gates -- --exact features_toml_selects_only_client_conformance
cargo test -q -p mason-conformance --test ci_gates -- --exact the_client_unit_suites_are_selected_by_their_paths
echo "s2919 OK"
