#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2522 exit test: s75's wait_state fails at once, with the reason, when the waited-on task failed.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
tmp=$(mktemp -d /tmp/mason-s2522.XXXXXX); trap 'rm -rf "$tmp"' EXIT
: > "$tmp/masond.log"
{
  echo 'root=$1; SECONDS=0'
  echo 'm() { if [ "$1 $2" = "task show" ]; then echo "reason: forced test failure"; else echo "#1 failed self Y"; fi; }'
  echo 'state_of() { echo failed; }'
  sed -n '/^fail() {/,/^}/p' scripts/exit/s75.sh
  sed -n '/^wait_state() {/,/^}/p' scripts/exit/s75.sh
  echo 'wait_state 1 landed 120'
} > "$tmp/t.sh"
set +e
out=$(bash "$tmp/t.sh" "$tmp" 2>&1); rc=$?
set -e
[ "$rc" -ne 0 ] || { echo "wait_state did not fail"; exit 1; }
echo "$out" | grep -q "reached failed while waiting for landed" || { echo "$out"; exit 1; }
echo "$out" | grep -q "reason: forced test failure" || { echo "$out"; exit 1; }
echo "s2522 OK"
