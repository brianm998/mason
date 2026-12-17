#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2100 exit test: the codec round-trip test counts every EventKind variant (decision 1875).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-store every_event_kind_round_trips
echo "OK s2100"
