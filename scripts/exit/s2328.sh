#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2328 exit test: a duration finding closes with a recovery verdict. A slowdown finding with a
# stored baseline, a landed fix and after-window values at half the gap closes `partial` and one
# new open slowdown finding cites it; back to baseline is `recovered`; flat is `no_change` with a
# revert proposal; rates keep the halving rule (core unit tests).
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-core --lib introspect::
cargo test -q -p mason-daemon --test it -- duration_verdict::
echo "s2328 OK"
