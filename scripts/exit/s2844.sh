#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2844 exit test: an agent's filing takes the lowest trust in its ancestry (decision 2600).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2844.md
cargo test -q -p mason-daemon --lib inherited_trust
cargo test -q -p mason-daemon --test it proposal_trust
echo "OK s2844"
