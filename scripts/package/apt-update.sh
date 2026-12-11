#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# `apt-get update` for release jobs on GitHub's Ubuntu runners. The preinstalled
# packages.microsoft.com source is not needed by any release step and its mirror answers 403 now
# and then, so its list is removed first. The update is retried (3 times, with a pause); a failure
# against the Ubuntu archive still fails the job. Usage: apt-update.sh
set -euo pipefail
sudo rm -f /etc/apt/sources.list.d/*microsoft* /etc/apt/sources.list.d/*azure-cli* 2>/dev/null || true
for f in /etc/apt/sources.list.d/*.list /etc/apt/sources.list.d/*.sources; do
  [ -e "$f" ] || continue
  if grep -q 'packages\.microsoft\.com' "$f"; then sudo rm -f "$f"; fi
done
n=1
until sudo apt-get update -o Acquire::Retries=3; do
  [ "$n" -lt 3 ] || { echo "apt-update: failed after $n attempts" >&2; exit 1; }
  n=$((n + 1))
  sleep "${APT_UPDATE_PAUSE:-10}"
done
