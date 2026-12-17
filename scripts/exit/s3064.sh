#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s3064 exit test (#2891): the suite's build step builds the test helper binaries once and the
# tests use them instead of a nested cargo build.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- --exact test_helpers_built::a_built_helper_that_exists_is_returned test_helpers_built::a_built_helper_that_is_missing_names_the_build_step test_helpers_built::an_unbuilt_helper_is_left_to_the_caller test_helpers_built::the_script_builds_the_helpers_for_the_workspace_only test_helpers_built::every_test_running_command_sets_the_flag
echo "s3064 passed"
