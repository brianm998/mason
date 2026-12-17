#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1819 exit test: CI watch attaches a signature-less red to the ticket for the same reusable job.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib ci_watch::
echo "OK s1819"
