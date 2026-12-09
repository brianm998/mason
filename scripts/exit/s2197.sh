#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2197 exit test: MASON's own .mason/mason.toml gives suite cargo-workspace a non-empty fast_command
# (the unit tier of a skipped landing batch, #500) that runs library tests through {project_test}.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -I - .mason/mason.toml <<'PY'
import sys, tomllib

d = tomllib.load(open(sys.argv[1], "rb"))
fast = d["suite"]["cargo-workspace"].get("fast_command", "").strip()
if not fast:
    print("FAIL: cargo-workspace has no fast_command", file=sys.stderr)
    sys.exit(1)
if "--lib" not in fast or "{project_test}" not in fast:
    print("FAIL: fast_command does not run the lib tests through {project_test}: " + fast, file=sys.stderr)
    sys.exit(1)
print("ok: cargo-workspace fast_command declared")
PY
