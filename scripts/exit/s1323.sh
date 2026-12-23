#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1323 exit test: a red, old or missing full test does not change what a batch narrows to. (It
# once let a batch narrow only past a ticketed red; 9a8728e292 removed that gate and its tests.)
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- nightly_no_narrow_gate::
echo "s1323 passed"
