#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 2412 exit test (#2392): a direct-ci landing waits for the configured workflow. A fast
# unrelated workflow does not land it, an all-skipped configured workflow is not verified (alert,
# nobody blamed), and the adapter's verdict reads every page and the commit statuses.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it ci_required::
cargo test -q -p mason-adapters --test github verdict
cargo test -q -p mason-adapters --test github pull_request
echo "s2412 OK"
