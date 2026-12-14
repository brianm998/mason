#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2803 exit test: the narrowing fixture ignores machine git config and the wall clock (#2808).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib narrowing::tests 2>&1 | tee /tmp/s2803.$$ | tail -5
grep -q "test result: ok" /tmp/s2803.$$ || { echo "narrowing tests did not all pass" >&2; rm -f /tmp/s2803.$$; exit 1; }
rm -f /tmp/s2803.$$
echo "s2803 OK"
