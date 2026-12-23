#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2270 exit test: the workspace version is written only in the root Cargo.toml.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
# The expected version is the workspace's own, so a release bump does not turn this red.
ver=$(awk '/^\[workspace\.package\]/{f=1;next} /^\[/{f=0} f && /^version *=/' Cargo.toml | cut -d'"' -f2)
[ -n "$ver" ] || { echo "no workspace version in Cargo.toml" >&2; exit 1; }
bash scripts/tests/workspace-version.sh
cargo metadata --format-version 1 --locked >/dev/null
if grep -rn "version = \"$ver\", path" crates/*/Cargo.toml; then echo "internal dependency repeats the version" >&2; exit 1; fi
git diff --exit-code -- Cargo.lock
[ "$(bash scripts/release-version.sh "v$ver-1")" = "$ver" ]
bash scripts/tests/release-version.sh
bash scripts/tests/release-assets.sh
echo "s2270 OK"
