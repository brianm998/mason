#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# The opencode hold test releases only after the provider wait is recorded (s2150).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
for _ in 1 2 3 4 5; do
    cargo test -q -p mason-daemon --test it opencode_hold::
done
