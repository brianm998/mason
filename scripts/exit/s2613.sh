#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2613 exit test: the e2e throwaway keys are generated as each job's minisign needs (-E only on Homebrew).
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"

test -f docs/decisions/2388-minisign-e2e-no-e-flag.md
python3 -I scripts/tests/release_workflow.py
# Only linux-e2e uses apt's minisign 0.11, which has no -E. Homebrew's minisign 2 in the macOS job
# needs it (its default key is SLH-DSA, which install.sh refuses; f4a47a9854).
job() { awk -v j="  $1:" '$0 == j {f=1; next} /^  [A-Za-z0-9_-]+:$/ {f=0} f' .github/workflows/release.yml; }
linux=$(job linux-e2e); mac=$(job macos-tarball-e2e)
grep -q 'minisign -G -f -W' <<< "$linux" || { echo "FAIL: linux-e2e makes no throwaway key without -E" >&2; exit 1; }
grep -q 'minisign -G -E -f -W' <<< "$mac" || { echo "FAIL: macos-tarball-e2e makes no throwaway key with -E" >&2; exit 1; }
n=$(grep -c 'minisign -G ' .github/workflows/release.yml)
[ "$n" -eq 2 ] || { echo "FAIL: $n throwaway-key generations, want 2" >&2; exit 1; }
n=$(grep -c 'export MASON_MINISIGN_PUBKEY' .github/workflows/release.yml)
[ "$n" -eq 2 ] || { echo "FAIL: $n MASON_MINISIGN_PUBKEY exports, want 2" >&2; exit 1; }
if grep -q 'tags: \["v\*"\]' .github/workflows/release.yml; then
  echo "FAIL: release.yml still runs on tag push" >&2; exit 1
fi
