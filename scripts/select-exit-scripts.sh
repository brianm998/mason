#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Prints the runnable exit scripts (scripts/exit/*.sh, not -real/-manual) a change can break, one
# path per line (s669). Static, no timing. Usage: select-exit-scripts.sh BASE_COMMIT
# A script is selected when it was added or edited, or its text names a changed path (or the changed
# file's name when it is under scripts/), the `-p <package>` of a changed crate, or `--test <target>`
# of a changed integration-test target, except that a changed file under crates/<c>/tests/ selects
# only scripts naming its module as a test path, `<stem>::` (s785, narrowed s1089: a bare word in
# prose selected scripts that never ran the module). Docs-only changes select nothing.
# A changed crates/<c>/src/**/<x>.rs (or src/bin/<x>.rs) is scoped the same way (s669/s785): a
# script must run the crate (`-p <name>`) AND name the module stem as a whole word. Crate roots
# (lib.rs, main.rs, build.rs, Cargo.toml) select only scripts naming the path; the workspace suite
# builds everything. 2026-11-24: crate-wide -p selection picked ~300 of 648 scripts per change.
# A test target's root (crates/<c>/tests/<target>/main.rs) selects only scripts naming its path.
set -uo pipefail
cd "$(git rev-parse --show-toplevel)"
base=${1-}
# MASON_EXIT_CHANGED_FILE names a file of changed paths to use instead (a check that runs only
# what changed since its last green, #1283).
# A remote run's checkout is shallow and has no base; MASON writes the change's files into the
# snapshot (s759), and that list is used instead of a diff.
list=${MASON_EXIT_CHANGED_FILE:-.mason/changed-files.txt}
[ -f "$list" ] || [ -n "$base" ] || { echo "usage: select-exit-scripts.sh BASE_COMMIT" >&2; exit 2; }
all=$(ls scripts/exit/*.sh 2>/dev/null | grep -Ev -- '-(real|manual)\.sh$' || true)
[ -n "$all" ] || exit 0
if [ -f "$list" ]; then changed=$(cat "$list"); else changed=$(git diff --name-only --diff-filter=ACDMRT "$base" HEAD); fi
sel=$(mktemp); fixed=$(mktemp); rx=$(mktemp)
trap 'rm -f "$sel" "$fixed" "$rx"' EXIT
# Every script is read once per kind, not once per changed path (s1350): patterns are collected while
# the changed list is walked, then `grep -lF -f` (fixed strings) and `grep -lE -f` (regexes) run over
# all scripts in one pass each. Scripts have no spaces in their names (s<N>.sh).
# shellcheck disable=SC2206
files=($all)
pick() { # pick FIXED_STRING | pick -E REGEX
  if [ "$1" = "-E" ]; then printf '%s\n' "$2" >> "$rx"; else printf '%s\n' "$1" >> "$fixed"; fi
  return 0
}
pick2() { # pick2 REGEX1 REGEX2: scripts matching both; the pair is rare (src modules), so two greps
  local first
  first=$(grep -lE -e "$1" -- "${files[@]}" 2>/dev/null)
  [ -n "$first" ] || return 0
  # shellcheck disable=SC2086
  grep -lE -e "$2" -- $first >> "$sel" 2>/dev/null
  return 0
}
while IFS= read -r f; do
  [ -n "$f" ] || continue
  case "$f" in
    docs/*|*.md) continue ;;
    # MASON's own snapshot files in a remote run (s759), not part of the change.
    .mason/run.json|.mason/changed-files.txt|.mason/base-sha) continue ;;
    scripts/exit/*.sh) echo "$f" | grep -Ev -- '-(real|manual)\.sh$' >> "$sel"; continue ;;
    scripts/exit/*) continue ;;
  esac
  pick "$f"
  case "$f" in scripts/*) pick "$(basename "$f")" ;; esac
  case "$f" in
    crates/*/*)
      c=${f#crates/}; c=${c%%/*}
      case "$f" in
        crates/$c/tests/*)
          # A test file is matched by its module's test path only (s785, s1089): crate-wide and
          # --test matches would select hundreds of scripts, and the bare module name also matches
          # prose; the cargo-workspace suite covers compile breaks.
          stem=$(basename "$f" .rs)
          # A target's root (tests/<target>/main.rs) mostly gains `mod` lines for new test files,
          # which select by their own names; matching the target name (`it`, an English word) as a
          # word picked ~305 scripts. Only the path pick above applies, as for crate roots.
          case "$f" in crates/$c/tests/*/main.rs) continue ;; esac
          case "$stem" in mod) stem=$(basename "$(dirname "$f")") ;; esac
          pick -E "(^|[^A-Za-z0-9_])$stem::"
          continue ;;
      esac
      # Crate roots: only the path pick above applies.
      case "$f" in crates/$c/Cargo.toml|crates/$c/build.rs|crates/$c/src/lib.rs|crates/$c/src/main.rs) continue ;; esac
      case "$f" in
        crates/$c/src/*.rs)
          stem=$(basename "$f" .rs)
          case "$stem" in mod) stem=$(basename "$(dirname "$f")") ;; esac
          name=$(sed -n 's/^name *= *"\(.*\)"/\1/p' "crates/$c/Cargo.toml" 2>/dev/null | head -n 1)
          [ -n "$name" ] && pick2 "(-p|--package)[ =]+$name([^A-Za-z0-9_-]|$)" "(^|[^A-Za-z0-9_-])$stem([^A-Za-z0-9_-]|$)"
          ;;
      esac
      ;;
  esac
done <<< "$changed"
[ -s "$fixed" ] && grep -lF -f "$fixed" -- "${files[@]}" >> "$sel" 2>/dev/null
[ -s "$rx" ] && grep -lE -f "$rx" -- "${files[@]}" >> "$sel" 2>/dev/null
sort -u "$sel" | while IFS= read -r s; do [ -e "$s" ] && echo "$s"; done
exit 0
