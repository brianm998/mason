#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
set -euo pipefail
cargo test -p mason-daemon --lib -- filtered
