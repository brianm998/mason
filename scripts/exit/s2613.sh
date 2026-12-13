#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2613 exit test: e2e throwaway keys are generated without -E (Ubuntu's minisign 0.11 rejects it).
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2613.md
test -f docs/decisions/2388-minisign-e2e-no-e-flag.md
python3 -I scripts/tests/release_workflow.py
if grep -q 'minisign -G -E' .github/workflows/release.yml; then
  echo "FAIL: a throwaway-key generation in release.yml passes -E" >&2; exit 1
fi
n=$(grep -c 'minisign -G -f -W' .github/workflows/release.yml)
[ "$n" -eq 2 ] || { echo "FAIL: $n throwaway-key generations, want 2" >&2; exit 1; }
n=$(grep -c 'export MASON_MINISIGN_PUBKEY' .github/workflows/release.yml)
[ "$n" -eq 2 ] || { echo "FAIL: $n MASON_MINISIGN_PUBKEY exports, want 2" >&2; exit 1; }
if grep -q 'tags: \["v\*"\]' .github/workflows/release.yml; then
  echo "FAIL: release.yml still runs on tag push" >&2; exit 1
fi
