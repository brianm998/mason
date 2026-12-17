#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 2740 exit test: a design-mode New Project session refuses Create (spec_not_approved)
# until the owner approved STARTUP.md, and Create then commits STARTUP.md at the repository root.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- newproject_spec
cargo test -q -p mason-daemon --lib newproject_spec
echo "s2740 OK"
