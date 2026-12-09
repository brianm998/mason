#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2197 exit test: MASON's own .mason/mason.toml gives suite cargo-workspace a non-empty fast_command
# (the unit tier of a skipped landing batch, #500) that runs library tests through {project_test}.
set -euo pipefail
cd "$(dirname "$0")/../.."
# Text scan (no tomllib: node pythons may be old): the fast_command line inside [suite.cargo-workspace].
fast=$(awk '/^\[/{in_s = ($0 == "[suite.cargo-workspace]")} in_s && /^fast_command[[:space:]]*=/{print; exit}' .mason/mason.toml)
if [ -z "$fast" ]; then
  echo "FAIL: cargo-workspace has no fast_command" >&2
  exit 1
fi
case "$fast" in
  *"--lib"*"{project_test}"*|*"{project_test}"*"--lib"*) ;;
  *) echo "FAIL: fast_command does not run the lib tests through {project_test}: $fast" >&2; exit 1 ;;
esac
echo "ok: cargo-workspace fast_command declared"
