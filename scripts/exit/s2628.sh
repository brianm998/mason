#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2628: the root DESIGN.md is gone and SECURITY.md names no `main` branch.
set -eu
cd "$(dirname "$0")/../.."
[ ! -e DESIGN.md ] || [ "$(wc -l < DESIGN.md)" -le 5 ]
! grep -q '`main`' SECURITY.md
grep -q 'Enforced by' docs/DESIGN.md
