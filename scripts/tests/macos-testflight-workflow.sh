#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Static check of .github/workflows/macos-testflight.yml.
set -euo pipefail
cd "$(dirname "$0")/../.."
f=.github/workflows/macos-testflight.yml
fail() { echo "FAIL: $1" >&2; exit 1; }
test -f "$f" || fail "missing $f"
if grep -q 'branches:' "$f"; then fail "has a branches: trigger"; fi
grep -q 'tags: \["v\*\.\*\.\*-\*"\]' "$f" || fail "no tag trigger"
grep -q '^  workflow_dispatch:' "$f" || fail "no workflow_dispatch"
for i in version build dry_run; do grep -q "^      $i:" "$f" || fail "input $i missing"; done
awk '/^      dry_run:/{d=1} d&&/default:/{print $2; exit}' "$f" | grep -qx true || fail "dry_run does not default to true"
grep -q 'group: testflight-macos-' "$f" || fail "no own concurrency group"
if grep -q 'github\.run_number' "$f"; then fail "uses run_number"; fi
grep -q 'release-version\.sh --build' "$f" || fail "build not from release-version.sh"
grep -q '::release-step destinations:testflight-macos start' "$f" || fail "no start marker"
grep -q '::release-step destinations:testflight-macos done build=' "$f" || fail "no done marker"
grep -q 'name: destinations:testflight-macos' "$f" || fail "upload step not named"
grep -q '::warning::Signing inputs are absent' "$f" || fail "no skip-on-missing-secrets warning"
# The upload step runs only for a real run, and the export step only for a dry run.
awk '/name: destinations:testflight-macos/{u=1} u&&/if:/{print; exit}' "$f" | grep -q '!inputs.dry_run' || fail "upload not guarded by !inputs.dry_run"
awk '/name: Export \(dry run/{u=1} u&&/if:/{print; exit}' "$f" | grep -q "&& inputs.dry_run" || fail "dry-run export not guarded"
n=$(grep -c 'destination.*<string>upload' "$f"); [ "$n" = 1 ] || fail "upload destination appears $n times"
if grep -Eqi 'reviewSubmission|gh release|action-gh-release|draft: *false' "$f"; then fail "submits or releases"; fi
grep -q 'rm -f "\$RUNNER_TEMP/AuthKey.p8"' "$f" || fail "key cleanup missing"
if command -v actionlint >/dev/null 2>&1; then actionlint "$f"; else echo "actionlint SKIPPED (not installed)"; fi
echo "macos-testflight-workflow OK"
