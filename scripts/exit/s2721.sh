#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2721 exit test: the phone tab root measures the space it is given, not its own content, so
# rotating to landscape and back settles; the split's panes plus divider fit the width exactly.
set -euo pipefail
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
    echo "s2721 skipped: needs macOS and Swift"; exit 0
fi
cd "$(dirname "$0")/../../clients/swift"
for f in PhoneLandscapeTests PhoneRotationTests PhoneLandscapeSnapshotTests; do
    swift test --filter "$f" 2>&1 | tee /tmp/s2721.$$.log
    grep -q "Executed [1-9][0-9]* test" /tmp/s2721.$$.log || { echo "s2721: $f missing"; exit 1; }
    if grep -q "with [1-9][0-9]* failure" /tmp/s2721.$$.log; then echo "s2721: $f red"; exit 1; fi
done
rm -f /tmp/s2721.$$.log
echo "s2721 passed"
