#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2764: owner-facing times are local, not UTC. The new unit tests pass, and none of the
# owner-facing builders still formats a literal UTC clock of its own.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2764.md
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || {
  cargo test -q -p mason-core local_time
  cargo test -q -p mason-core usage_text
  cargo test -q -p mason-releases downloads
}
# The body of a named fn: from its signature line to the first line that is just "}".
body() { awk -v pat="$2" '$0 ~ pat {on=1} on {print} on && /^}/ {exit}' "$1"; }
chk() {
  local text
  text=$(body "$1" "$2")
  [ -n "$text" ] || { echo "FAIL $2 not found in $1"; exit 1; }
  if printf '%s\n' "$text" | grep -Eq '" UTC|UTC"|Z"'; then
    echo "FAIL $2 in $1 still formats a literal UTC time"; exit 1
  fi
}
chk crates/core/src/usage_text.rs '^pub fn clock'
chk crates/core/src/usage_text.rs '^pub fn resets[(]'
chk crates/core/src/usage_text.rs '^pub fn blocked'
chk crates/daemon/src/holds.rs '^pub fn when[(]'
chk crates/daemon/src/holds.rs '^pub fn when_tz'
chk crates/daemon/src/nodes.rs '^fn clock_hm'
chk crates/daemon/src/node_doctor.rs '^pub[(]crate[)] fn hhmm'
chk crates/daemon/src/http/admin.rs '^fn pause_text'
chk crates/daemon/src/releases/downloads.rs '^fn local_date'
# The slowdown title is built from the local time; the body keeps UTC for the parser.
grep -q 'since {since_local}' crates/core/src/introspect.rs
! grep -q 'to {} since {since}"' crates/core/src/introspect.rs
echo "OK s2764"
