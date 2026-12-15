#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2859 exit test: the Unix self-test fixture must still run.
set -euo pipefail
cd "$(dirname "$0")/../.."

out=$(cargo test -q -p mason-daemon --lib -- --exact update::tests::a_selftest_with_huge_output_fails_with_its_first_lines) || { echo "$out" >&2; exit 1; }
echo "$out"
grep -Fq 'test result: ok. 1 passed' <<<"$out"
echo "OK s2859"
