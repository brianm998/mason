#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s1669 exit test: s02 ignores only the workspace-hack crate, and still fails on a real core dependency.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'mason-workspace-hack' scripts/exit/s02.sh
cp crates/core/Cargo.toml /tmp/core-toml.$$
trap 'cp /tmp/core-toml.$$ crates/core/Cargo.toml; rm -f /tmp/core-toml.$$' EXIT
bash scripts/exit/s02.sh >/dev/null
printf 'mason-engine = { path = "../engine" }\n' >> crates/core/Cargo.toml
if bash scripts/exit/s02.sh >/dev/null 2>&1; then echo "s02 missed a real core dependency" >&2; exit 1; fi
echo "s1669 OK"
