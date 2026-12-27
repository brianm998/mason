#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2918 exit test: client suites reuse builds; Gradle runs once; iOS Release is nightly (#2896).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- --exact client_caches::no_workflow_builds_or_restores_an_unused_swiftpm_cache
cargo test -q -p mason-daemon --test it -- --exact client_caches::run_artifacts_have_a_short_retention
cargo test -q -p mason-daemon --test it -- --exact client_caches::swift_suites_use_a_scratch_path
cargo test -q -p mason-daemon --test it -- --exact client_caches::gradle_caches_are_on
cargo test -q -p mason-daemon --test it -- --exact client_caches::compose_clients_runs_gradle_once
cargo test -q -p mason-daemon --test it -- --exact client_caches::ios_release_runs_only_nightly_or_on_release_paths
bash scripts/tests/ios-release-paths.sh
