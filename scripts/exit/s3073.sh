#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s3073 exit test: the Compose desktop monitor's testing pause dialog and banner (#2816). Gradle is the
# only thing that can run the Compose unit and offscreen render tests, so this is a script and not a cargo test.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s3073.md
grep -q 'feature.landing-testing-pause' clients/features.toml
cargo run -q -p mason-conformance -- features clients/features.toml

if [ -n "${MASON_SKIP_COMPOSE:-}" ] || ! command -v gradle >/dev/null; then
  echo "== (Compose tests skipped: MASON_SKIP_COMPOSE is set or gradle is missing)"
else
  (cd clients/compose && gradle --console=plain :core:test --tests 'mason.monitor.TestingPauseTest' \
    :app:test --tests 'mason.monitor.ui.TestingPauseUiTest')
fi
echo "OK s3073"
