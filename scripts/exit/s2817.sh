#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Check both source registrations and the assembled HTTP service.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-core --lib every_route_has_exactly_one_row_and_no_row_is_stale
cargo test -q -p mason-daemon --test it http_routes::
echo "s2817 OK"
