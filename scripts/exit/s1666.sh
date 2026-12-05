#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1666 exit test: cargo tests are narrowed only by the files a task changed and the tests the
# coverage map says ran them; no word, stem, crate name or path is matched against source text.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib -- affected:: scope::
echo "s1666 passed"
