#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1819 exit test: CI watch attaches a signature-less red to the ticket for the same reusable job.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1819.md
cargo test -q -p mason-daemon --lib ci_watch::
echo "OK s1819"
