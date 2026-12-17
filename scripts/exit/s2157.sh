#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2157 exit test: the star-like rehearsal case reports all eight hand-list gaps with evidence in the
# fixture's files, and files exactly the expected tasks.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it release_setup_star_like::
