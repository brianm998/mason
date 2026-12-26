#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Static check of .github/workflows/ios-testflight.yml.
set -euo pipefail
cd "$(dirname "$0")/../.."
f=.github/workflows/ios-testflight.yml
fail() { echo "FAIL: $1" >&2; exit 1; }
test -f "$f" || fail "missing $f"
if grep -q 'branches:' "$f"; then fail "has a branches: trigger"; fi
if grep -Eq '^  push:|^on: *\[?push|tags:' "$f"; then fail "has a push trigger (two runs per tag)"; fi
grep -q '^  workflow_dispatch:' "$f" || fail "no workflow_dispatch"
for i in version build dry_run; do grep -q "^      $i:" "$f" || fail "input $i missing"; done
if grep -q 'github\.run_number' "$f"; then fail "uses run_number"; fi
grep -q 'release-version\.sh --build' "$f" || fail "build not from release-version.sh"
grep -q '::release-step destinations:testflight done build=' "$f" || fail "no upload evidence marker"
grep -q 'name: destinations:testflight' "$f" || fail "upload step not named"
if grep -Eqi 'reviewSubmission|submit|gh release|action-gh-release|draft: *false' "$f"; then fail "submits or releases"; fi
grep -q 'rm -f "\$RUNNER_TEMP/AuthKey.p8"' "$f" || fail "key cleanup missing"
grep -q 'plutil -extract aps-environment' "$f" || fail "the archive's push entitlement is not checked"
if command -v actionlint >/dev/null 2>&1; then actionlint "$f"; else echo "actionlint SKIPPED (not installed)"; fi
echo "ios-testflight-workflow OK"
