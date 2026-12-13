#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# #2647: a fixture map plus a landed change: the changed function's test is stale, and once the
# map is measured again the next pick no longer includes it.
set -e
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --test it -- covmap_refresh::
