#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Remove test-built MASON.app bundles from the Launch Services database, so a bundle a test
# built (and then deleted) never answers `mason://` links (decision 2008). Call it before
# deleting the bundle. Cleanup only: a missing lsregister or a path that was never registered
# is not a failure, so this always exits 0.
lsregister=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
[ -x "$lsregister" ] || exit 0
for app in "$@"; do
  [ -n "$app" ] || continue
  "$lsregister" -u "$app" >/dev/null 2>&1
done
exit 0
