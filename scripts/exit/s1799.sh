#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# #2024 exit test: an owner note is kept with its kind and author.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- owner_notes::an_owner_note_is_kept_with_its_kind_and_by
echo "s1799: ok"
