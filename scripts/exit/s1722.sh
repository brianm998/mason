#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1722 exit test: the version and build engine (stage note, purity, golden tests, the route
# over a scratch repository with drafts and a public build, and the CLI's wording).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
test -f docs/stages/s1722.md
bash scripts/check-pure.sh crates/releases/src
cargo test -q -p mason-releases
cargo test -q -p mason-daemon --test it release_version
cargo test -q -p mason-pipeline release::tests::a_version_answer
echo "s1722 passed"
