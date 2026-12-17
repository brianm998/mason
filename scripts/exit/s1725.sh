#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1725 exit test: held or waiting time is not silence for the stall watcher. The unit tests of
# `tick` and a real daemon whose suite tree is held by a fake shed past kill_after_s, then
# released, and finishes green.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib watch::
cargo test -q -p mason-daemon --test it stall_hold::
echo "s1725 OK"
