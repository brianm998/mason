#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Reads changed paths on stdin, one per line; prints `true` when any is a path that needs the
# iOS Release build (ios.yml, decision 2670), else `false`.
set -euo pipefail
if grep -qxE 'clients/swift/ios/project\.yml|clients/swift/Package\.swift|clients/swift/Package\.resolved|\.github/actions/ios-setup/.*|\.github/workflows/ios-testflight\.yml|\.github/workflows/ios\.yml'; then
  echo true
else
  echo false
fi
