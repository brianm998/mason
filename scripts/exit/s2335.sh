#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2335 exit test: the compose e2e jobs look for the runtime files jpackage really ships, and
# the .deb's xdg menu calls cannot fail an install.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -I scripts/tests/release_workflow.py
bash -n clients/compose/packaging/name-installers.sh
grep -q '^Summary: ' docs/stages/s2335.md
echo "s2335: ok"
