#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 2111 exit test: refine split (#1750). Approving a split brief files three queued,
# explored children in dependency order, the parent ends canceled as an umbrella, and the
# issue stays open until the last child lands and then closes.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-store --lib codec::
cargo test -q -p mason-engine --test matrix
cargo test -q -p mason-daemon --lib tracker::
cargo test -q -p mason-daemon --test it intake_split::
echo "s2111 OK"
