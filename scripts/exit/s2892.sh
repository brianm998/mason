#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2892 exit test: a refused self base config holds without a newer build; decision recorded.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'no newer build is known yet' crates/daemon/src/update_plan.rs
grep -q 'a_refused_config_for_self_holds_without_a_newer_build' crates/daemon/src/update_plan.rs
test -f docs/decisions/2645-hold-refused-base-config.md
echo "s2892 OK"
