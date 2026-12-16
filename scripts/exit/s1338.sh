#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# A fixture branch whose resolution drops a base line is refused at submit.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --lib submit_refuses_a_merge_that_drops_a_landed_line_and_names_it
