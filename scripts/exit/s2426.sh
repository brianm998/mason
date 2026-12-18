#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2426 exit test: the loopback port needs the owner secret, a loopback Host and no browser
# Origin (#2371). Real TCP against a daemon served on port 0.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib loopback
cargo test -q -p mason-protocol --lib client
cargo test -q -p mason-pipeline --bin mason find_reads_the_owner_secret
cargo test -q -p mason-daemon --test it -- loopback_secret::
echo "OK s2426"
