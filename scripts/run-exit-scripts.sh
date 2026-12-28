#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Runs every scripts/exit/sNN.sh that needs no real service, person or device.
# Scripts needing those are named sNN-real.sh or sNN-manual.sh and are skipped.
#
# Environment:
#   MASON_EXIT_SHARD=i/n          run only shard i of n. Scripts are assigned by weight
#                                 (scripts/exit/weights.txt, seconds per script), heaviest
#                                 first onto the lightest shard, so membership does not
#                                 move when a script is added. Unknown scripts weigh
#                                 MASON_EXIT_DEFAULT_WEIGHT (60).
#   MASON_EXIT_SCRIPT_LIMIT_S=N   kill a script after N seconds and report it as
#                                 `FAILED: scripts/exit/sNN.sh (over N s)`. 0 or unset: no limit.
#   MASON_EXIT_FALLBACK=1         use the watcher even where timeout(1) exists (tests).
#   MASON_EXIT_PLAN=1             print the scripts of the shard and exit.
#   MASON_EXIT_SHARDS_FOR=SECONDS print how many shards keep each under SECONDS of weight
#                                 (sum of the weights, divided, rounded up, then raised until the
#                                 heaviest-first plan fits; at least 10, at most 40) and exit.
#                                 ci.yml's `exit-plan` job uses it to size the matrix (#2898).
#                                 MASON_EXIT_SHARDS_MIN changes the floor of 10 (#3750).
#                                 Output: `MASON-EXIT-TIME sNNN <s>` per script run, and one
#                                 `MASON-EXIT-PLAN sNNN ...` line first (the shard's scripts), so a
#                                 cut-off job's log says which scripts never ran.
#   MASON_EXIT_DIR, MASON_EXIT_WEIGHTS   other script directory / weights file (tests).
#   MASON_EXIT_MEASURED           weights measured from finished runs (scripts/record-exit-weights.sh),
#                                 same format; they override weights.txt. Default: weights.measured.txt
#                                 in the script directory, if it exists.
#   MASON_EXIT_SELECTED           space-separated script paths (even empty, when set): plan over
#                                 these only, not the whole directory (#1277). The changed-scripts
#                                 runner uses it, so a shard's load is balanced on what it runs.
#   MASON_CARGO_RUN_LOG=FILE      libtest lines of a cargo-workspace run on this very tree (decision
#                                 2751): a covered marked script prints `PASS sNN (from cargo-workspace)`
#                                 and does not run; the cargo shim answers covered `cargo test` calls.
#   MASON_EXIT_REPEAT=N           read by the repetition scripts (s80, s99, s169, s170, s482,
#                                 s497): how many times each runs its cargo test.
set -uo pipefail
cd "$(git rev-parse --show-toplevel)"
dir=${MASON_EXIT_DIR:-scripts/exit}
weights=${MASON_EXIT_WEIGHTS:-$dir/weights.txt}
measured=${MASON_EXIT_MEASURED:-$dir/weights.measured.txt}
limit=${MASON_EXIT_SCRIPT_LIMIT_S:-0}
shard=${MASON_EXIT_SHARD:-1/1}; si=${shard%/*}; sn=${shard#*/}
# Kept here and not passed on: a script that runs this runner plans its own list.
have_selected=${MASON_EXIT_SELECTED+x}; selected=${MASON_EXIT_SELECTED-}
unset MASON_EXIT_SELECTED

# The scripts of this shard, one path per line, in name order.
plan() {
  local list=()
  local s
  if [ "$have_selected" = x ]; then
    for s in $(printf '%s\n' $selected | sort -u); do list+=("$s"); done
  else
    for s in "$dir"/s[0-9][0-9].sh "$dir"/s[0-9][0-9][0-9].sh "$dir"/s[0-9][0-9][0-9][0-9].sh; do
      [ -e "$s" ] && list+=("$s")
    done
  fi
  [ ${#list[@]} -gt 0 ] || return 0
  printf '%s\n' "${list[@]}" | awk -v target="${MASON_EXIT_SHARDS_FOR:-0}" -v si="$si" -v sn="$sn" -v least="${MASON_EXIT_SHARDS_MIN:-10}" -v wf="$weights" -v mf="$measured" -v dw="${MASON_EXIT_DEFAULT_WEIGHT:-60}" '
    BEGIN { while ((getline line < wf) > 0) { split(line, f, " "); if (f[1] ~ /^s[0-9]+$/ && f[2] ~ /^[0-9]+$/) w[f[1]] = f[2] + 0 }
      while ((getline line < mf) > 0) { split(line, f, " "); if (f[1] ~ /^s[0-9]+$/ && f[2] ~ /^[0-9]+$/) w[f[1]] = f[2] + 0 } }
    { n++; path[n] = $0; name = $0; sub(/.*\//, "", name); sub(/\.sh$/, "", name)
      wt[n] = (name in w) ? w[name] : dw + 0 }
    END {
      # heaviest first; equal weights in name order (the input order)
      for (a = 1; a <= n; a++) idx[a] = a
      for (a = 2; a <= n; a++) { v = idx[a]; b = a - 1
        while (b >= 1 && wt[idx[b]] < wt[v]) { idx[b + 1] = idx[b]; b-- }
        idx[b + 1] = v }
      if (target + 0 > 0) {
        sum = 0; for (a = 1; a <= n; a++) sum += wt[a]
        c = int(sum / target); if (c * target < sum) c++
        if (c < least + 0) c = least + 0
        if (c > 40) c = 40
        for (;;) {
          for (k = 1; k <= c; k++) tot[k] = 0
          mx = 0
          for (a = 1; a <= n; a++) { best = 1
            for (k = 2; k <= c; k++) if (tot[k] < tot[best]) best = k
            tot[best] += wt[idx[a]]; if (tot[best] > mx) mx = tot[best] }
          if (mx <= target + 0 || c >= 40) break
          c++
        }
        print c; exit
      }
      for (k = 1; k <= sn; k++) tot[k] = 0
      for (a = 1; a <= n; a++) { i = idx[a]; best = 1
        for (k = 2; k <= sn; k++) if (tot[k] < tot[best]) best = k
        tot[best] += wt[i]; owner[i] = best }
      for (i = 1; i <= n; i++) if (owner[i] == si) print path[i]
    }'
}

if [ -n "${MASON_EXIT_PLAN:-}" ]; then plan; exit 0; fi
if [ -n "${MASON_EXIT_SHARDS_FOR:-}" ]; then
  case $MASON_EXIT_SHARDS_FOR in *[!0-9]*|0) echo "MASON_EXIT_SHARDS_FOR must be a whole number of seconds" >&2; exit 2 ;; esac
  n=$(plan)
  # No scripts at all: the floor.
  echo "${n:-10}"; exit 0
fi

# A script's daemon must not act on what else this machine is doing, and a real
# CPU reading would also replace the compile counts the scripts set up. A script
# that drives the gate itself sets its own file.
cpu=$(mktemp); echo 0 > "$cpu"; printf 'cpu_file=%s\n' "$cpu" > "$cpu.cfg"; export MASON_TEST_CONFIG="$cpu.cfg"
# A `cargo test` that runs no test fails its script (decision 2657): a shim first on PATH.
shimdir=$(mktemp -d)
trap 'rm -f "$cpu" "$cpu.cfg"; rm -rf "$shimdir"' EXIT
real_cargo=$(command -v cargo)
if [ -n "$real_cargo" ] && bash "$(dirname "$0")/cargo-only.sh" shim "$shimdir"; then
  # Inside another runner `cargo` is that runner's shim, which is not the real cargo.
  if bash "$(dirname "$0")/cargo-only.sh" is-shim "$real_cargo"; then
    real_cargo=$(bash "$(dirname "$0")/cargo-only.sh" real-cargo)
  fi
  export MASON_REAL_CARGO=$real_cargo PATH="$shimdir:$PATH"
fi
# MASON_CARGO_RUN_LOG (decision 2751): the libtest lines of a cargo-workspace run on this tree; see
# scripts/run-changed-exit-scripts.sh. Read here, not passed on to the scripts.
run_log=${MASON_CARGO_RUN_LOG:-}
unset MASON_CARGO_RUN_LOG MASON_CARGO_SHIM_LOG MASON_CARGO_SHIM_COUNT
shim_count=
answered=0
if [ -n "$run_log" ] && [ -s "$run_log" ]; then
  shim_count=$(mktemp)
  export MASON_CARGO_SHIM_LOG=$run_log MASON_CARGO_SHIM_COUNT=$shim_count
else
  run_log=
fi

# The pids of process group $1 and of everything started under one of them, whatever group it
# moved to (a test's own daemon). Read before a signal: once a parent is gone its children are init's.
tree_pids() {
  ps -A -o pid= -o ppid= -o pgid= 2>/dev/null | awk -v g="$1" -v me="$$" '
    { ppid[$1] = $2; if ($3 == g) t[$1] = 1 }
    END { do { more = 0; for (p in ppid) if (!(p in t) && (ppid[p] in t)) { t[p] = 1; more = 1 } } while (more)
          for (p in t) if (p + 0 > 1 && p != me) print p }'
}

# Ends everything left of the script that leads process group $1: TERM, a short grace period, then
# KILL. Only that group and what descends from it: no other script's, step's or person's processes.
reap_group() {
  local g=$1 n=0 pids p alive
  kill -0 -- "-$g" 2>/dev/null || return 0
  pids=$(tree_pids "$g")
  kill -TERM -- "-$g" $pids 2>/dev/null
  while [ $n -lt 20 ]; do
    alive=
    kill -0 -- "-$g" 2>/dev/null && alive=1
    for p in $pids; do kill -0 "$p" 2>/dev/null && alive=1; done
    [ -n "$alive" ] || return 0
    sleep 0.1; n=$((n + 1))
  done
  pids="$pids $(tree_pids "$g")"
  kill -KILL -- "-$g" $pids 2>/dev/null
  return 0
}

# Starts a command in a process group of its own (pgid = its pid, left in $pid). A signal to
# the runner's group no longer reaches it, so one is passed on.
start_group() {
  set -m
  "$@" </dev/null & pid=$!
  set +m
  trap 'stop_script; exit 130' INT TERM HUP
}

# Ends the script in flight and its watcher. Reads run_limited's `pid` and `watcher`.
stop_script() {
  trap '' INT TERM HUP
  reap_group "$pid"
  if [ -n "${watcher:-}" ]; then pkill -P "$watcher" 2>/dev/null; kill "$watcher" 2>/dev/null; fi
}

# Runs one script under the limit. Returns 0 pass, 1 fail, 2 over the limit.
run_limited() {
  local s=$1 rc pid watcher=
  if [ "$limit" -le 0 ] 2>/dev/null; then
    start_group bash "$s"; wait "$pid"; rc=$?; reap_group "$pid"
    [ $rc -eq 0 ] && return 0 || return 1
  fi
  local t=""
  if command -v timeout >/dev/null; then t=timeout; elif command -v gtimeout >/dev/null; then t=gtimeout; fi
  [ -n "${MASON_EXIT_FALLBACK:-}" ] && t=""
  if [ -n "$t" ]; then
    start_group "$t" -k 10 "$limit" bash "$s"; wait "$pid"; rc=$?; reap_group "$pid"
    [ $rc -eq 0 ] && return 0
    { [ $rc -eq 124 ] || [ $rc -eq 137 ]; } && return 2
    return 1
  fi
  # No timeout(1) (macOS): a watcher ends the script and everything it started.
  local flag; flag=$(mktemp); rm -f "$flag"
  start_group bash "$s"
  ( sleep "$limit"; if kill -0 "$pid" 2>/dev/null; then : > "$flag"; reap_group "$pid"; fi ) </dev/null >/dev/null 2>&1 &
  watcher=$!
  wait "$pid"; rc=$?
  # Kill the watcher's sleep first: killing only the subshell orphans `sleep $limit`, which keeps
  # the stdout pipe into `tee` open until the limit passes (a 60-minute hang on macOS CI).
  # A watcher that is ending the script is left to finish: it knows processes that are init's by now.
  if [ ! -e "$flag" ]; then pkill -P "$watcher" 2>/dev/null; kill "$watcher" 2>/dev/null; fi
  wait "$watcher" 2>/dev/null
  reap_group "$pid"
  if [ -e "$flag" ]; then rm -f "$flag"; return 2; fi
  [ $rc -eq 0 ] && return 0 || return 1
}

# The first panic (with its message line) or failing line of a script's log, for the summary.
# A script's own `== ` headings are not failures, and neither is the word "error" in prose:
# only the forms a failure is reported in count. With none, the last line is named.
cause_of() {
  local clean; clean=$(mktemp)
  sed $'s/\x1b\\[[0-9;]*[A-Za-z]//g' "$1" > "$clean"
  local n c=""
  local re='panicked at|FAIL|MASON-VACUOUS|not ok|timed out waiting|(^|:)[[:space:]]*error(\[E[0-9]+\])?:|^[[:space:]]*(Error|fatal):|[A-Za-z]Error:|##\[error\]'
  n=$(grep -naE "$re" "$clean" | grep -vaE '^[0-9]+:== ' | head -n 1 | cut -d: -f1)
  if [ -n "$n" ]; then
    c=$(sed -n "${n}p" "$clean")
    case $c in *"panicked at"*) c="$c $(sed -n "$((n + 1))p" "$clean")" ;; esac
  else
    c=$(grep -av '^[[:space:]]*$' "$clean" | tail -n 1)
    if [ -n "$c" ]; then c="last output: $c"; else c="no output"; fi
  fi
  rm -f "$clean"
  printf '%s' "$c" | tr '\r\n' '  ' | sed 's/[[:space:]][[:space:]]*/ /g' | cut -c1-200
}

fail=0; failed=""; causes=""
# What this shard was to run, so the log of a job GitHub cuts off still says what never ran.
echo "MASON-EXIT-PLAN $(plan | sed 's|.*/||; s|\.sh$||' | tr '\n' ' ')"
while IFS= read -r -u 3 s; do
  [ -n "$s" ] || continue
  name=$(basename "$s" .sh)
  echo "== $s"
  if [ -n "$run_log" ] && MASON_CARGO_RUN_LOG=$run_log bash "$(dirname "$0")/cargo-only.sh" covers "$s"; then
    echo "PASS $name (from cargo-workspace)"
    answered=$((answered + 1))
    continue
  fi
  start=$SECONDS
  log=$(mktemp)
  run_limited "$s" 2>&1 | tee "$log"; rc=${PIPESTATUS[0]}
  # The cargo test lines moved to docs/exit-scripts/cargo-manifest.txt (#2882) are part of the script.
  if [ "$rc" -eq 0 ]; then
    MASON_CARGO_ONLY_RUN_LOG=$run_log bash "$(dirname "$0")/cargo-only.sh" manifest "$s" 2>&1 | tee -a "$log"
    [ "${PIPESTATUS[0]}" -eq 0 ] || rc=1
  fi
  echo "$name: $((SECONDS - start)) s"
  echo "MASON-EXIT-TIME $name $((SECONDS - start))"
  case $rc in
    0) ;;
    2) echo "FAILED: $s (over $limit s)" >&2; fail=1; failed="$failed $s (over $limit s)"
       echo "-- last 40 lines of $name" >&2; tail -n 40 "$log" >&2 ;;
    *) echo "FAILED: $s" >&2; fail=1; failed="$failed $s"
       echo "-- last 40 lines of $name" >&2; tail -n 40 "$log" >&2 ;;
  esac
  [ "$rc" -eq 0 ] || causes="$causes  cause $name: $(cause_of "$log")"$'\n'
  rm -f "$log"
done 3< <(plan)
if [ "$answered" -gt 0 ]; then
  echo "exit-scripts: $answered script(s) answered from the cargo-workspace run"
fi
if [ -n "$shim_count" ]; then
  shim_n=$(wc -l < "$shim_count" | tr -d ' ')
  rm -f "$shim_count"
  if [ "${shim_n:-0}" -gt 0 ]; then
    echo "exit-scripts: $shim_n cargo line(s) answered from the cargo-workspace run by the shim"
  fi
fi
[ "$fail" -eq 0 ] || printf '%s' "$causes" >&2
[ "$fail" -eq 0 ] || echo "FAILED scripts:$failed" >&2
exit $fail
