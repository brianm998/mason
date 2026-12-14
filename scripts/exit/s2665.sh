#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2665 exit test: the daemon compiles with its unix-only password-file code gated.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo check -p mason-daemon --all-targets
