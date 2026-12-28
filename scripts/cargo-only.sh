#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Exit scripts marked `# mason: cargo-only` (#1281): scripts whose only work is `cargo test` lines.
#
#   cargo-only.sh valid FILE   exit 0 when FILE is marked and its code really is only cargo test lines.
#   cargo-only.sh problems FILE   prints why a marked FILE is not cargo-only (nothing when it is).
#   cargo-only.sh covers FILE  exit 0 when FILE is a valid marked script and the log named by
#                              MASON_CARGO_RUN_LOG (decision 2751: the libtest lines of a cargo-workspace
#                              run on this very tree) answers each of its cargo lines.
#   cargo-only.sh answer ARGS  the shim's check for one `cargo test` call (see shim).
#   cargo-only.sh run          runs the cargo test lines of the selected marked scripts, inside the
#                              cargo-workspace suite's own run, and prints `test cargo-only/sNNN ... ok`
#                              for each script whose lines all passed and each ran a test. A script
#                              that failed or ran no test prints `MASON-CARGO-ONLY sNNN FAILED (why)`
#                              and the run exits 1. Does nothing unless MASON_CARGO_ONLY_EXTRAS=1 (the
#                              daemon sets it when exit scripts run beside the cargo suite).
#                              Lines with the same target selection (`-p X --test it`) share one cargo call
#                              with all their filters after `--` (#1576); a red grouped run is run again
#                              line by line to name the failing script.
#                              No cargo call is started once MASON_CARGO_ONLY_BUDGET_S (600) seconds have
#                              passed here (s1470): these lines share the cargo suite's time limit. One
#                              left out is not reported as passed, so the exit scripts run it whole.
#                              A line whose filters each match a test that passed in this very run (the
#                              daemon tees the run's stdout to MASON_CARGO_ONLY_RUN_LOG, #1584), and
#                              match no test that failed or was ignored there, is answered from it and
#                              not run: the same tree and the same test name answer the line. The
#                              others run with MASON_CARGO_ONLY_CARGO_ARGS (the suite's runner
#                              `--config`) right after `cargo test`, to reuse the suite's build.
#   cargo-only.sh manifest [--retired] [--narrowed] ID_OR_PATH...
#                              checks the rows of docs/exit-scripts/cargo-manifest.txt (#2882) of the
#                              named exit scripts: `sNNNN <package> <target> <filter>`, the cargo test
#                              lines moved out of mixed scripts. With a log (MASON_CARGO_ONLY_RUN_LOG,
#                              else MASON_CARGO_RUN_LOG) a row passes only when each filter matches a
#                              `test NAME ... ok` line and no failed or ignored one (covered_by_run); a
#                              row with no such line is `MASON-CARGO-ONLY sNNNN FAILED (manifest row
#                              ... matched no passing test)`, never a pass. With no log each row runs
#                              once through `cargo test` (the shim on PATH in the runners). With
#                              --narrowed (the log is of a run that may be narrowed to the change) a row
#                              the log lacks runs through `cargo test` too, and each of its filters must
#                              match a passing test there and no failed or ignored one. A script
#                              whose rows all pass prints `test cargo-manifest/sNNNN ... ok`. With
#                              --retired the rows of ids in cargo-manifest-retired.txt whose script no
#                              longer exists are checked too, when there is a
#                              log; one the log lacks (a narrowed run) runs through cargo. The file is read
#                              from this script's own tree (the base commit's, under MASON_GATES).
#                              `run` and run-changed-exit-scripts.sh pass --narrowed.
#   cargo-only.sh shim DIR     writes an executable `cargo` into DIR (decision 2657). It runs the real
#                              cargo (`real-cargo` below; never another shim) and, for
#                              `cargo [+toolchain] test` without --no-run/--list/--help/--version, adds up
#                              the `test result: ok. N passed` lines: a call that exited 0 with a total
#                              of 0 prints `MASON-VACUOUS: cargo test ARGS ran no test` and exits 3.
#                              With MASON_CARGO_SHIM_LOG (the runners' copy of MASON_CARGO_RUN_LOG) a
#                              call whose filters the log covers is not run: the shim prints the
#                              matching `test NAME ... ok` lines and a `test result: ok. N passed` line.
#                              Every other call passes through unchanged. The exit-script runners put
#                              DIR first on PATH, so every cargo line of every script is covered.
#                              A shim run inside 8 others exits 127 (MASON_CARGO_SHIM_DEPTH).
#   cargo-only.sh is-shim FILE exit 0 when FILE is a shim written by `shim` (its marker line).
#   cargo-only.sh real-cargo   prints MASON_REAL_CARGO when it is executable and no shim, else the
#                              first `cargo` on PATH that is no shim; exit 1 when there is none.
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

# Does the main run's log answer this line? Needs filters, each matching a passing test name (a filter
# that matches no `ok` name is never covered) and no test that did not pass. The log is `$2`, else
# MASON_CARGO_ONLY_RUN_LOG. Prints nothing and returns 1 when it does not.
# The names are matched with `case`, never piped to `grep -q` (decision 3433): grep exits at its first
# match, and under pipefail the SIGPIPEd writer of a log larger than the pipe buffer read as "no match".
covered_by_run() {
  local filt=$1 f log=${2:-${MASON_CARGO_ONLY_RUN_LOG:-}}
  [ -n "$filt" ] && [ -n "$log" ] && [ -s "$log" ] || return 1
  local okn badn
  okn=$(sed -n -E 's/^test (.*) \.\.\. ok( <[0-9.]+s>)?$/\1/p' "$log")
  badn=$(sed -n -E 's/^test (.*) \.\.\. (FAILED|ignored).*$/\1/p' "$log")
  set -f
  for f in $filt; do
    case "$okn" in *"$f"*) ;; *) set +f; return 1 ;; esac
    case "$badn" in *"$f"*) set +f; return 1 ;; esac
  done
  set +f
  return 0
}

# Does the manifest hold rows of script FILE (#2882)? Such a script is not only cargo lines any more:
# `valid` and `covers` say no, so a runner never passes it as answered by the cargo run without its rows.
has_rows() {
  local mf id
  mf=${MASON_CARGO_MANIFEST:-$(cd "$(dirname "$0")" && pwd)/../docs/exit-scripts/cargo-manifest.txt}
  id=$(basename "$1" .sh)
  [ -f "$mf" ] && awk -v id="$id" '$1 == id {f = 1} END {exit !f}' "$mf"
}

# `covers FILE`: a valid marked script every cargo line of which is answered by the log named by
# MASON_CARGO_RUN_LOG (decision 2751). Exit 0 when so. The log must exist and be non-empty.
covers() {
  local f=$1 l sp tab log=${MASON_CARGO_RUN_LOG:-} n=0
  tab=$(printf '\t')
  [ -n "$log" ] && [ -s "$log" ] || return 1
  [ -z "$(problems "$f")" ] || return 1
  ! has_rows "$f" || return 1
  while IFS= read -r l; do
    [ -n "$l" ] || continue
    n=$((n + 1))
    sp=$(split_line "$l")
    [ -n "$sp" ] || return 1
    covered_by_run "${sp#*"$tab"}" "$log" || return 1
  done <<EOT
$(cargo_lines "$f")
EOT
  [ $n -gt 0 ]
}

# `answer ARGS...`: the arguments of a `cargo test` call (after `test`). When every filter of it is
# covered by the log of MASON_CARGO_RUN_LOG, prints the matching `test NAME ... ok` lines and one
# `test result: ok. N passed` line and returns 0. No filter, a libtest flag after `--`, an uncovered
# filter or no log: prints nothing and returns 1 (the call runs for real).
answer() {
  local log=${MASON_CARGO_RUN_LOG:-} w filt= after=0 skip=0 f names name n=0
  [ -n "$log" ] && [ -s "$log" ] || return 1
  set -f
  for w in "$@"; do
    if [ $skip -eq 1 ]; then skip=0; continue; fi
    if [ $after -eq 1 ]; then
      case "$w" in -*) set +f; return 1 ;; esac
      filt="$filt $w"; continue
    fi
    case "$w" in
      --) after=1 ;;
      -p|--package|--test|--bin|--example|--bench|--features|-F|--exclude|--target|--profile|-j|--jobs|--manifest-path|--config|--color|--message-format|--target-dir)
        skip=1 ;;
      -*) ;;
      *) filt="$filt $w" ;;
    esac
  done
  set +f
  filt=${filt# }
  covered_by_run "$filt" "$log" || return 1
  names=$(sed -n -E 's/^test (.*) \.\.\. ok( <[0-9.]+s>)?$/\1/p' "$log")
  set -f
  while IFS= read -r name; do
    for f in $filt; do
      case "$name" in *"$f"*) printf 'test %s ... ok\n' "$name"; n=$((n + 1)); break ;; esac
    done
  done <<EOT
$names
EOT
  set +f
  printf 'test result: ok. %s passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n' "$n"
  [ -z "${MASON_CARGO_SHIM_COUNT:-}" ] || echo answered >> "$MASON_CARGO_SHIM_COUNT" 2>/dev/null
  return 0
}

# The line with the suite's cargo arguments after `cargo test`.
with_args() {
  local a=${MASON_CARGO_ONLY_CARGO_ARGS:-}
  if [ -n "$a" ]; then printf 'cargo test %s%s\n' "$a" "${1#cargo test}"; else printf '%s\n' "$1"; fi
}

# Reads FILE once, with builtins only: a process per line kept the kernel busy. Sets `marked` to 1 when
# a whole line is the mark, and `code` to the lines that are neither blank nor comment. A file with a
# NUL byte is never cargo-only (`read` would drop the byte). Blank and comment lines are found without
# `=~`, which fails on a line holding invalid UTF-8.
read_script() {
  local l=
  marked=0 code=
  [ -f "$1" ] || { echo "cargo-only: $1: no such file" >&2; return 0; }
  while IFS= read -r l || [ -n "$l" ]; do
    [ "$l" != "$mark" ] || marked=1
    [[ ${l%%'#'*} != *[![:space:]]* ]] || code+=$l$'\n'
  done < "$1"
  if [ -n "$code" ] && IFS= read -r -d '' l 2>/dev/null < "$1"; then code="Binary file $1 matches"; fi
}
is_marked() { local marked code; read_script "$1"; [ $marked -eq 1 ]; }
cargo_lines() {
  local marked code l
  read_script "$1"
  while IFS= read -r l; do
    [[ $l =~ $cargo_re ]] && printf '%s\n' "$l"
  done <<<"$code"
  return 0
}

problems() {
  local f=$1 l marked code cargo=0 more=
  read_script "$f"
  [ $marked -eq 1 ] || { echo "not marked"; return; }
  while IFS= read -r l; do
    [ -n "$l" ] || continue
    if [[ $l =~ $cargo_re ]]; then cargo=1
    elif ! [[ $l =~ $other_re ]]; then more+="line is more than cargo test: $l"$'\n'
    fi
  done <<<"$code"
  [ $cargo -eq 1 ] || echo "no cargo test line"
  printf '%s' "$more"
}

# Words of a plain `cargo test` line split into the target selection (`key`: everything but the test
# filters, with -q dropped) and the test filters. Prints "key<TAB>filters", or nothing when the line
# cannot be grouped (quoted text, or a libtest flag after `--`): it then runs alone.
split_line() {
  local w key= filt= after=0 skip=0
  case "$1" in *\"*) return 0 ;; esac
  set -f
  for w in ${1#cargo test}; do
    if [ $skip -eq 1 ]; then key="$key $w"; skip=0; continue; fi
    if [ $after -eq 1 ]; then
      case "$w" in -*) set +f; return 0 ;; esac
      filt="$filt $w"; continue
    fi
    case "$w" in
      -q|--quiet) ;;
      --) after=1 ;;
      -p|--package|--test|--bin|--example|--bench|--features|-F|--exclude|--target|--profile|-j|--jobs)
        key="$key $w"; skip=1 ;;
      -*) key="$key $w" ;;
      *) filt="$filt $w" ;;
    esac
  done
  set +f
  printf '%s\t%s\n' "${key# }" "${filt# }"
}

# Runs one cargo test line on its own, as before grouping: appends why it is bad to file `$2`.
run_line() {
  local l=$1 bad=$2 out rc n
  out=$(mktemp)
  l=$(printf '%s\n' "$l" | sed -E 's/ (-q|--quiet)( |$)/ /g')
  l=$(with_args "$l")
  eval "$l" > "$out" 2>&1 </dev/null; rc=$?
  cat "$out"
  if [ $rc -ne 0 ]; then echo "a cargo test line failed: $l" >> "$bad"
  else
    n=$(sed -n 's/^test result: ok\. \([0-9][0-9]*\) passed.*/\1/p' "$out" | awk '{t += $1} END {print t + 0}')
    [ "$n" -ne 0 ] || echo "ran no test: $l" >> "$bad"
  fi
  rm -f "$out"
}

# One cargo call for every line with the target selection `$2`, filters of all of them after `--`.
# Records `$work/bad.ID` for a script with a bad line. A red grouped run, or a line whose filters
# matched no passing test, is run again line by line so the failing script is named. After a green
# call only the lines with an unmatched filter run again.
run_group() {
  local work=$1 key=$2 recs=$3 id raw filt f all=0 cmd filters= out rc ok=1 again=
  while IFS="$(printf '\t')" read -r id raw filt; do
    [ -n "$filt" ] || all=1
    for f in $filt; do case " $filters " in *" $f "*) ;; *) filters="$filters $f" ;; esac; done
  done <<EOT
$recs
EOT
  cmd=$(with_args "cargo test $key")
  if [ $all -eq 0 ] && [ -n "$filters" ]; then cmd="$cmd --$filters"; fi
  out=$(mktemp)
  # tee streams the output as it is printed, so a failure is seen while the call still runs.
  set -f; eval "$cmd" 2>&1 | tee "$out"; rc=${PIPESTATUS[0]}; set +f
  if [ $rc -ne 0 ]; then ok=0; again=$recs; else
    local names n miss
    names=$(sed -n 's/^test \(.*\) \.\.\. ok\( <[0-9.]*s>\)\{0,1\}$/\1/p' "$out")
    n=$(sed -n 's/^test result: ok\. \([0-9][0-9]*\) passed.*/\1/p' "$out" | awk '{t += $1} END {print t + 0}')
    # A green call answers every line whose filters each matched; only the others run again.
    while IFS="$(printf '\t')" read -r id raw filt; do
      miss=0
      if [ -z "$filt" ]; then [ "$n" -ne 0 ] || miss=1; fi
      for f in $filt; do case "$names" in *"$f"*) ;; *) miss=1 ;; esac; done
      if [ $miss -eq 1 ]; then ok=0; again="$again$id$(printf '\t')$raw$(printf '\t')$filt
"; fi
    done <<EOT
$recs
EOT
  fi
  rm -f "$out"
  [ $ok -eq 1 ] && return 0
  echo "cargo-only: grouped run was not green, running its lines one by one"
  while IFS="$(printf '\t')" read -r id raw filt; do
    [ -n "$id" ] || continue
    run_line "$raw" "$work/bad.$id"
  done <<EOT
$again
EOT
  return 0
}

# `manifest [--retired] ID_OR_PATH...` (#2882): see the header. Exit 1 when a row failed.
manifest() {
  local top here mf rf want= a id log retired=0 narrowed=0 bad=0 pk tg filt row f l work rows rid
  here=$(cd "$(dirname "$0")" && pwd)
  mf=${MASON_CARGO_MANIFEST:-$here/../docs/exit-scripts/cargo-manifest.txt}
  if [ ! -f "$mf" ] && [ -z "${MASON_CARGO_MANIFEST:-}" ]; then
    # A gate snapshot may hold only scripts/: fall back to the checkout's own manifest.
    top=$(git rev-parse --show-toplevel 2>/dev/null) || top=
    [ -n "$top" ] && [ -f "$top/docs/exit-scripts/cargo-manifest.txt" ] && mf=$top/docs/exit-scripts/cargo-manifest.txt
  fi
  rf=${MASON_CARGO_MANIFEST_RETIRED:-$(dirname "$mf")/cargo-manifest-retired.txt}
  if [ ! -f "$mf" ]; then
    # A manifest named by MASON_CARGO_MANIFEST that is not there is an error, never a pass; a tree
    # with no manifest at all (a scratch repository) has no rows.
    [ -z "${MASON_CARGO_MANIFEST:-}" ] && return 0
    echo "MASON-CARGO-ONLY manifest FAILED (no manifest file at $mf)"
    return 1
  fi
  cd "$(git rev-parse --show-toplevel)" || { echo "MASON-CARGO-ONLY manifest FAILED (not in a git tree)"; return 1; }
  log=${MASON_CARGO_ONLY_RUN_LOG:-${MASON_CARGO_RUN_LOG:-}}
  [ -n "$log" ] && [ -s "$log" ] || log=
  for a in "$@"; do
    if [ "$a" = --retired ]; then retired=1; continue; fi
    if [ "$a" = --narrowed ]; then narrowed=1; continue; fi
    id=$(basename "$a" .sh)
    case " $want " in *" $id "*) ;; *) want="$want $id" ;; esac
  done
  if [ $retired -eq 1 ] && [ -n "$log" ] && [ -f "$rf" ]; then
    while IFS= read -r id; do
      case "$id" in ''|'#'*) continue ;; esac
      [ -e "scripts/exit/$id.sh" ] && continue
      case " $want " in *" $id "*) ;; *) want="$want $id" ;; esac
    done < "$rf"
  fi
  work=$(mktemp -d)
  for id in $want; do
    rows=$(awk -v id="$id" '$1 == id' "$mf")
    [ -n "$rows" ] || continue
    : > "$work/bad.$id"
    while read -r rid pk tg filt; do
      [ -n "$pk" ] || continue
      [ "$tg" = - ] && tg=
      # `--test NAME` and `--bin NAME` are two words of the target.
      case "$tg" in --test|--bin) tg="$tg ${filt%% *}"; filt=${filt#* } ;; esac
      row="$rid $pk ${tg:--} $filt"
      if [ -n "$log" ] && covered_by_run "$filt" "$log"; then
        :
      elif [ $narrowed -eq 0 ] && [ -n "$log" ] && [ -e "scripts/exit/$id.sh" ]; then
        # A selected script's row the cargo run did not pass is red, never a pass (#2882).
        echo "manifest row $row matched no passing test" >> "$work/bad.$id"
      else
        # No log, a retired row (its script is deleted) or, with --narrowed (the cargo suite's hook and
        # the changed-scripts runner, whose log may be narrowed to the change), a row the log lacks: run it. A row that
        # runs no test is red there too (run_line).
        l="cargo test"
        for f in ${pk//,/ }; do l="$l -p $f"; done
        l="$l${tg:+ $tg} -- $filt"
        run_line "$l" "$work/bad.$id" | tee "$work/out"
        # A selected script's row run here is judged as a logged one: each filter matches a passing
        # test and no failed or ignored one (#4309).
        if [ $narrowed -eq 1 ] && [ -n "$log" ] && [ -e "scripts/exit/$id.sh" ] \
          && [ ! -s "$work/bad.$id" ] && ! covered_by_run "$filt" "$work/out"; then
          echo "manifest row $row matched no passing test" >> "$work/bad.$id"
        fi
      fi
    done <<EOT
$rows
EOT
    if [ -s "$work/bad.$id" ]; then
      echo "MASON-CARGO-ONLY $id FAILED ($(head -1 "$work/bad.$id"))"
      bad=1
    else
      echo "test cargo-manifest/$id ... ok"
    fi
  done
  rm -rf "$work"
  return $bad
}

run() {
  [ -n "${MASON_CARGO_ONLY_EXTRAS:-}" ] || return 0
  cd "$(git rev-parse --show-toplevel)" || return 0
  local here base selected s id l all=0 sp n=0 keys k recs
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
  local work tab
  tab=$(printf '\t')
  work=$(mktemp -d); trap 'rm -rf "$work"' RETURN
  : > "$work/scripts"; : > "$work/recs"
  for s in $selected; do
    case "$s" in *-real.sh|*-manual.sh) continue ;; esac
    [ -e "$s" ] || continue
    is_marked "$s" || continue
    [ -z "$(problems "$s")" ] || continue
    id=$(basename "$s" .sh)
    echo "$id" >> "$work/scripts"
    while IFS= read -r l; do
      [ -n "$l" ] || continue
      n=$((n + 1))
      sp=$(split_line "$l")
      if [ -n "$sp" ] && covered_by_run "${sp#*"$tab"}"; then
        echo "cargo-only: $id: already passed in this run: $l"
        continue
      fi
      if [ -n "$sp" ]; then k=${sp%%"$tab"*}; else k="alone $n"; fi
      # key, script, raw line, filters
      printf '%s\t%s\t%s\t%s\n' "$k" "$id" "$l" "${sp#*"$tab"}" >> "$work/recs"
    done <<EOT
$(cargo_lines "$s")
EOT
  done
  # Groups in order of first appearance.
  keys=$(awk -F'\t' '!seen[$1]++ {print $1}' "$work/recs")
  while IFS= read -r k; do
    [ -n "$k" ] || continue
    recs=$(awk -F'\t' -v k="$k" '$1 == k {printf "%s\t%s\t%s\n", $2, $3, $4}' "$work/recs")
    if [ $((SECONDS - start)) -ge "$budget" ]; then
      printf '%s\n' "$recs" | cut -f1 | sort -u | while IFS= read -r id; do echo "$id" >> "$work/left"; done
      continue
    fi
    case "$k" in
      "alone "*) run_alone=1 ;;
      *) run_alone=0 ;;
    esac
    if [ $run_alone -eq 1 ]; then
      while IFS="$tab" read -r id l _f; do
        run_line "$l" "$work/bad.$id"
      done <<EOT
$recs
EOT
    else
      run_group "$work" "$k" "$recs"
    fi
  done <<EOT
$keys
EOT
  manifest --retired --narrowed $selected || all=1
  while IFS= read -r id; do
    if [ -s "$work/bad.$id" ]; then
      echo "MASON-CARGO-ONLY $id FAILED ($(head -1 "$work/bad.$id"))"
      all=1
    elif [ -f "$work/left" ] && grep -qxF -- "$id" "$work/left"; then
      echo "cargo-only: $id left to the exit scripts (${budget} s spent here)"
    else
      echo "test cargo-only/$id ... ok"
    fi
  done < "$work/scripts"
  return $all
}

# Is FILE a cargo shim written by `shim` below? Its marker line says so. The shim gets this function
# and `real_cargo` with `declare -f`, so they use nothing of this script.
is_shim() {
  head -c 4096 "$1" 2>/dev/null | grep -a '^# Written by scripts/cargo-only\.sh shim' >/dev/null
}

# The real cargo: MASON_REAL_CARGO when it is executable and no shim, else the first `cargo` on PATH
# that is no shim. Taking a shim for the real cargo makes the call run itself without end.
real_cargo() {
  local p=${MASON_REAL_CARGO:-} dirs
  if [ -n "$p" ] && [ -x "$p" ] && ! is_shim "$p"; then printf '%s\n' "$p"; return 0; fi
  IFS=: read -r -a dirs <<< "$PATH"
  for p in "${dirs[@]}"; do
    [ -n "$p" ] || continue
    if [ -f "$p/cargo" ] && [ -x "$p/cargo" ] && ! is_shim "$p/cargo"; then printf '%s\n' "$p/cargo"; return 0; fi
  done
  return 1
}

# Writes the cargo shim into directory `$1`.
shim() {
  local d=${1:?dir}
  mkdir -p "$d" || return 1
  local self; self=$(cd "$(dirname "$0")" && pwd)/cargo-only.sh
  {
    printf '%s\n' '#!/usr/bin/env bash' \
      '# Written by scripts/cargo-only.sh shim: a `cargo test` that runs no test is red (decision 2657).' \
      '# SPDX-License-Identifier: GPL-3.0-or-later'
    printf 'cargo_only_sh=%q\n' "$self"
    declare -f is_shim real_cargo
    cat <<'SHIM'
# A backstop against a shim that is taken for the real cargo all the same: each shim counts itself.
# A real cargo whose tests start a runner of their own adds one level, well under the limit.
depth=${MASON_CARGO_SHIM_DEPTH:-0}
case "$depth" in ''|*[!0-9]*) depth=0 ;; esac
if [ "$depth" -ge 8 ]; then
  echo "cargo shim: nested $depth deep, a shim is calling itself; no cargo run" >&2
  exit 127
fi
export MASON_CARGO_SHIM_DEPTH=$((depth + 1))
real=$(real_cargo) || { echo "cargo shim: no real cargo on PATH" >&2; exit 127; }
orig=("$@")
i=1
case "${1:-}" in +*) i=2 ;; esac
[ "${!i:-}" = test ] || exec "$real" "$@"
for a in "$@"; do
  case "$a" in --no-run|--list|--help|-h|--version|-V) exec "$real" "$@" ;; esac
done
# A call whose filters the cargo-workspace run of this tree already passed is answered from its log.
if [ -n "${MASON_CARGO_SHIM_LOG:-}" ]; then
  shift "$((i))"
  if MASON_CARGO_RUN_LOG=$MASON_CARGO_SHIM_LOG bash "$cargo_only_sh" answer "$@" 2>/dev/null; then exit 0; fi
  set -- "${orig[@]}"
fi
out=$(mktemp)
"$real" "$@" | tee "$out"
rc=${PIPESTATUS[0]}
n=$(sed -n 's/^test result: ok\. \([0-9][0-9]*\) passed.*/\1/p' "$out" | awk '{t += $1} END {print t + 0}')
rm -f "$out"
if [ "$rc" -eq 0 ] && [ "$n" -eq 0 ]; then
  echo "MASON-VACUOUS: cargo $* ran no test"
  exit 3
fi
exit "$rc"
SHIM
  } > "$d/cargo"
  chmod +x "$d/cargo"
}

case "${1:-}" in
  shim) shim "${2:?dir}" ;;
  is-shim) is_shim "${2:?file}" ;;
  real-cargo) real_cargo ;;
  valid) [ -z "$(problems "${2:?file}")" ] && ! has_rows "$2" ;;
  problems) problems "${2:?file}" ;;
  run) run ;;
  manifest) shift; manifest "$@" ;;
  covers) covers "${2:?file}" ;;
  answer) shift; answer "$@" ;;
  *) echo "usage: cargo-only.sh valid|problems|covers FILE | run | manifest [--retired] ID... | shim DIR | is-shim FILE | real-cargo | answer ARGS" >&2; exit 2 ;;
esac
