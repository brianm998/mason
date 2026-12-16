#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2902 exit test: landing.toml's text is kept by base tip, so the git_blips test moves the tip
# before it arms the failing git stubs; an unreadable file is still no answer.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test git_blips
echo "s2902 passed"
