#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2141 exit test: the release-setup rehearsal runs the three fixtures (an empty CLI, a script-released
# app, a workflow MASON does not drive) and compares the filed task lists with the expected ones.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it release_setup_rehearsal::
