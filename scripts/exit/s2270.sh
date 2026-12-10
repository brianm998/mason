#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2270 exit test: the workspace version is written only in the root Cargo.toml.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
bash scripts/tests/workspace-version.sh
cargo metadata --format-version 1 --locked >/dev/null
if grep -rn 'version = "0.1.0", path' crates/*/Cargo.toml; then echo "internal dependency repeats the version" >&2; exit 1; fi
git diff --exit-code -- Cargo.lock
[ "$(bash scripts/release-version.sh v0.1.0-1)" = "0.1.0" ]
bash scripts/tests/release-version.sh
bash scripts/tests/release-assets.sh
echo "s2270 OK"
