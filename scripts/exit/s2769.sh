#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2769: sequential remote verdict cases reuse the node slot after cleanup.
set -euo pipefail
cd "$(dirname "$0")/../.."

name=a_red_run_and_a_failed_build_give_the_verdicts_a_local_run_gives
out=$(cargo test -p mason-daemon --test nodes "$name" -- --exact 2>&1) || {
    printf '%s\n' "$out" >&2
    exit 1
}
printf '%s\n' "$out"
grep -Fxq "test $name ... ok" <<<"$out"
