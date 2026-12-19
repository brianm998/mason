#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2514 exit test: release e2e jobs sign SHA256SUMS with a throwaway key; one run per tag.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"

python3 -I scripts/tests/release_workflow.py
# The macOS job's key is an Ed25519 one (`-G -E`, minisign 2.x), the Linux job's has no -E (apt's
# 0.11 has none): both are throwaway keys with -f -W.
n=$(grep -cE 'minisign -G( -E)? -f -W' .github/workflows/release.yml)
[ "$n" -eq 2 ] || { echo "FAIL: $n throwaway-key generations, want 2" >&2; exit 1; }
n=$(grep -c 'export MASON_MINISIGN_PUBKEY' .github/workflows/release.yml)
[ "$n" -eq 2 ] || { echo "FAIL: $n MASON_MINISIGN_PUBKEY exports, want 2" >&2; exit 1; }
if grep -q 'tags: \["v\*"\]' .github/workflows/release.yml; then
  echo "FAIL: release.yml still runs on tag push" >&2; exit 1
fi
