#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2502 exit test: .mason/mason.toml parses and every tracked file is mapped.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s2502 skipped: needs macOS and Swift (and is not run by the Rust job)"; exit 0
fi
cargo test -q -p mason-pipeline --bin mason definition::tests::the_paths_that_ran_everything_are_now_mapped
cargo test -q -p mason-pipeline --bin mason definition::tests::no_tracked_file_but_the_definition_is_unmapped
echo "s2502 ok"
