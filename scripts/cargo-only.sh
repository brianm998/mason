#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Exit scripts marked `# mason: cargo-only` (#1281): scripts whose only work is `cargo test` lines.
#
#   cargo-only.sh valid FILE   exit 0 when FILE is marked and its code really is only cargo test lines.
#   cargo-only.sh problems FILE   prints why a marked FILE is not cargo-only (nothing when it is).
#   cargo-only.sh run          runs the cargo test lines of the selected marked scripts, inside the
#                              cargo-workspace suite's own run, and prints `test cargo-only/sNNN ... ok`
#                              for each script whose lines all passed and each ran a test. A script
#                              that failed or ran no test prints `MASON-CARGO-ONLY sNNN FAILED (why)`
#                              and the run exits 1. Does nothing unless MASON_CARGO_ONLY_EXTRAS=1 (the
#                              daemon sets it when exit scripts run beside the cargo suite).
#                              No script is started once MASON_CARGO_ONLY_BUDGET_S (600) seconds have
#                              passed here (s1470): these lines share the cargo suite's time limit. One
#                              left out is not reported as passed, so the exit scripts run it whole.
#
# What is allowed in a marked script's code (comments and blank lines are free): `set -euo pipefail`,
# the `cd` to the repository root, `echo "plain text"`, and `cargo test ...` lines with plain words or
# double-quoted text only (no pipe, redirect, `;`, `&`, `$`, backtick or parenthesis). The runner
# answers such a script from the cargo suite's result instead of running it; a landing run and
# the nightly full CI still run it whole.
set -uo pipefail
mark='# mason: cargo-only'
cargo_re='^cargo test( [A-Za-z0-9_:./=+@%,-]+| "[^"$`\\]*")*$'
other_re='^(set -[euo]+( pipefail)?|cd "\$\(dirname "\$0"\)/\.\./\.\."|cd "\$\(git rev-parse --show-toplevel\)"|echo "[^"$`\\]*")$'

is_marked() { grep -qxF -- "$mark" "$1"; }
code_of() { grep -vE '^[[:space:]]*(#|$)' "$1" || true; }
cargo_lines() { code_of "$1" | grep -E -- "$cargo_re" || true; }

problems() {
  local f=$1 l
  is_marked "$f" || { echo "not marked"; return; }
  [ -n "$(cargo_lines "$f")" ] || echo "no cargo test line"
  while IFS= read -r l; do
    [ -n "$l" ] || continue
    printf '%s\n' "$l" | grep -qE -- "$cargo_re" && continue
    printf '%s\n' "$l" | grep -qE -- "$other_re" && continue
    echo "line is more than cargo test: $l"
  done <<EOT
$(code_of "$f")
EOT
}

run() {
  [ -n "${MASON_CARGO_ONLY_EXTRAS:-}" ] || return 0
  cd "$(git rev-parse --show-toplevel)" || return 0
  local here base selected s id l out rc n bad all=0
  local budget=${MASON_CARGO_ONLY_BUDGET_S:-600} start=$SECONDS
  here=$(cd "$(dirname "$0")" && pwd)
  # The same selection scripts/run-changed-exit-scripts.sh makes.
  if [ -n "${MASON_EXIT_ONLY:-}" ]; then
    selected=
    for s in $MASON_EXIT_ONLY; do [ -e "$s" ] && selected="$selected $s"; done
  else
    base=
    if [ ! -f .mason/changed-files.txt ]; then
      base=$(git merge-base "${MASON_BASE:-origin/develop}" HEAD 2>/dev/null) || return 0
    fi
    selected=$(bash "$here/select-exit-scripts.sh" "$base") || return 0
  fi
  out=$(mktemp); trap 'rm -f "$out"' RETURN
  for s in $selected; do
    case "$s" in *-real.sh|*-manual.sh) continue ;; esac
    [ -e "$s" ] || continue
    is_marked "$s" || continue
    [ -z "$(problems "$s")" ] || continue
    id=$(basename "$s" .sh)
    if [ $((SECONDS - start)) -ge "$budget" ]; then
      echo "cargo-only: $id left to the exit scripts (${budget} s spent here)"
      continue
    fi
    bad=
    while IFS= read -r l; do
      [ -n "$l" ] || continue
      # Quiet output has no per-test lines, so a failure would not be named.
      l=$(printf '%s\n' "$l" | sed -E 's/ (-q|--quiet)( |$)/ /g')
      eval "$l" > "$out" 2>&1; rc=$?
      cat "$out"
      if [ $rc -ne 0 ]; then bad="a cargo test line failed: $l"; break; fi
      n=$(sed -n 's/^test result: ok\. \([0-9][0-9]*\) passed.*/\1/p' "$out" | awk '{t += $1} END {print t + 0}')
      if [ "$n" -eq 0 ]; then bad="ran no test: $l"; break; fi
    done <<EOT
$(cargo_lines "$s")
EOT
    if [ -z "$bad" ]; then
      echo "test cargo-only/$id ... ok"
    else
      echo "MASON-CARGO-ONLY $id FAILED ($bad)"
      all=1
    fi
  done
  return $all
}

case "${1:-}" in
  valid) [ -z "$(problems "${2:?file}")" ] ;;
  problems) problems "${2:?file}" ;;
  run) run ;;
  *) echo "usage: cargo-only.sh valid|problems FILE | run" >&2; exit 2 ;;
esac
