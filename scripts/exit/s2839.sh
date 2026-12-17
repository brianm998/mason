#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# An infra-only CI red is not kept for reuse by landing batches.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --test it landing_infra_red_reuse
