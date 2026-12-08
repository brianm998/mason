#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# #2042: narrow_never without narrow_smoke runs whole; a vacuous narrowed run reruns whole.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-testing --lib narrow::
cargo test -p mason-daemon --test it narrow_vacuous_whole::
test -f docs/stages/s2059.md
