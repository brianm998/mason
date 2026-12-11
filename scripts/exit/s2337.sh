#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2337 exit test: release.yml, ios-testflight.yml and release.toml name the App Store Connect key
# with one set (ASC_KEY_P8, ASC_KEY_ID, ASC_ISSUER_ID), and every secret the release-setup prompt
# lists is read by some workflow.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2337.md
python3 -I scripts/tests/release_workflow.py
echo "OK s2337"
