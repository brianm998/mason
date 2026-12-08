#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage s1809 exit test: diagnosis contracts carry the state-tool hook.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
for f in diagnose diagcause repeatred; do
  grep -q 'crate::statetools::attach(&contract, d)' "crates/daemon/src/$f.rs" || { echo "$f: no state hook" >&2; exit 1; }
done
