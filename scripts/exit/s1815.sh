#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1815 exit test: a host lost in a Mac reboot is attributed to it, and the downtime alert lists it.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-step-host --lib registry::
cargo test -q -p mason-daemon --test it -- downtime::
echo "OK s1815"
