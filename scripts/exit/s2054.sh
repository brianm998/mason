#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2054 exit test: the five Releases/Release views built from scripted events equal their
# goldens in schemas/golden/releases/, and the parity file has the releases entries.
set -uo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it releases_view:: || { echo "s2054: views differ"; exit 1; }
cargo test -q -p mason-conformance || { echo "s2054: conformance failed"; exit 1; }
echo "s2054 passed"
