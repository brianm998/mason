#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The `regression` suite (decision 2756, amended by 2989): reads .mason/regression-tests.txt, groups
# its lines by cargo selector (everything before `--`), builds every target once with one
# `--no-run` call, then runs each group once with the union of its test names (a line with no
# names runs the whole target) as `<cargo test command> <selector> -- <names> [--exact]`, and prints cargo's own `test NAME ... ok` lines, which the suite's
# regex parser reads. A line whose cargo call fails without any failed test (a build error, a
# filter that is not a package) prints `test regression_line_N ... FAILED` and the end of its
# output, so a red is never silent. Exits 1 when any line failed.
#
#   run-regression-tests.sh CARGO TEST COMMAND...   (the project's `test` command, as {project_test})
set -u
file=".mason/regression-tests.txt"
if [ ! -f "$file" ]; then
  echo "test regression_file ... FAILED"
  echo "no $file in $(pwd)"
  exit 1
fi
# Lines are grouped by selector; parallel arrays (bash 3.2 has no associative arrays).
gsel=()
gnames=()
gwhole=()
gexact=()
gfirst=()
pkgs=""
targets=""
n=0
while IFS= read -r raw || [ -n "$raw" ]; do
  line="${raw%%#*}"
  line="$(printf '%s' "$line" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')"
  [ -z "$line" ] && continue
  n=$((n + 1))
  case "$line" in
    *" -- "*) sel="${line%% -- *}"; rest="${line#* -- }" ;;
    *" --") sel="${line% --}"; rest="" ;;
    *) sel="$line"; rest="" ;;
  esac
  sel="$(printf '%s' "$sel" | tr -s '[:space:]' ' ')"
  # Pairs for the one build call.
  set -f
  prev=""
  for w in $sel; do
    case "$prev" in
      -p) case " $pkgs " in *" $w "*) ;; *) pkgs="$pkgs $w" ;; esac ;;
      --test) case "$targets " in *" --test $w "*) ;; *) targets="$targets --test $w" ;; esac ;;
    esac
    case "$w" in
      --lib|--bins) case "$targets " in *" $w "*) ;; *) targets="$targets $w" ;; esac ;;
    esac
    prev="$w"
  done
  names=""
  exact=0
  for w in $rest; do
    if [ "$w" = "--exact" ]; then exact=1; else names="$names $w"; fi
  done
  set +f
  idx=-1
  i=0
  while [ "$i" -lt "${#gsel[@]}" ]; do
    if [ "${gsel[$i]}" = "$sel" ]; then idx=$i; break; fi
    i=$((i + 1))
  done
  if [ "$idx" -lt 0 ]; then
    idx=${#gsel[@]}
    gsel+=("$sel")
    gnames+=("")
    gwhole+=(0)
    gexact+=(0)
    gfirst+=("$n")
  fi
  if [ -z "$names" ]; then
    gwhole[$idx]=1
  else
    gnames[$idx]="${gnames[$idx]}$names"
  fi
  [ "$exact" -eq 1 ] && gexact[$idx]=1
done < "$file"

[ "${#gsel[@]}" -eq 0 ] && exit 0

# One build of every target (cargo compiles them in parallel); a failure here shows again, named,
# in the group that needs the target.
set -f
eval "$* --no-run$(for p in $pkgs; do printf ' -p %s' "$p"; done)$targets" >/dev/null 2>&1
set +f

rc=0
i=0
while [ "$i" -lt "${#gsel[@]}" ]; do
  sel="${gsel[$i]}"
  first="${gfirst[$i]}"
  if [ "${gwhole[$i]}" -eq 1 ]; then
    cmd="$* $sel"
  else
    cmd="$* $sel --${gnames[$i]}"
    [ "${gexact[$i]}" -eq 1 ] && cmd="$cmd --exact"
  fi
  set -f
  out="$(eval "$cmd" 2>&1)"
  st=$?
  set +f
  printf '%s\n' "$out"
  if [ "$st" -ne 0 ]; then
    rc=1
    if ! printf '%s\n' "$out" | grep -q ' \.\.\. FAILED'; then
      echo "test regression_line_$first ... FAILED"
      echo "line $first (cargo test $sel) exited $st:"
      printf '%s\n' "$out" | tail -n 30
    fi
  fi
  i=$((i + 1))
done
exit "$rc"
