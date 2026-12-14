#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2757: a suite command edit is scoped, and a pipeline edit requires all suites.
set -euo pipefail
cd "$(dirname "$0")/../.."
output=$(
  cargo test -q -p mason-definition --lib definition_change::tests::definition_change_exit_selection -- --exact --nocapture
)
printf '%s\n' "$output"
grep -Fxq 'command edit selected alpha' <<< "$output"
grep -Fxq 'pipeline edit selected all suites' <<< "$output"
echo "OK s2757"
