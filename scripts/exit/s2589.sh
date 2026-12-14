#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2589 exit test (task #2629): the selfguard repository-config test asserts the refusal of a
# code-running key and passes on the unchanged guard.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2589.md
grep -q 'contains("diff.x.textconv")' crates/daemon/tests/it/selfguard.rs
echo "s2589 OK"
