#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# A scripted-agent task with an oversized plan is split before develop starts, into tasks
# chained by --after (s1412).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it critic::
cargo test -q -p mason-daemon --lib critic::
