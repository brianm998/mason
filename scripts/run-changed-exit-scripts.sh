#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Runs the exit scripts the daemon selected for this change (decision 1658): the ones the change
# adds or edits, and the ones its coverage map says execute or read what the change touched. The
# daemon hands the list over as a file (scripts/select-exit-scripts.sh says where); with none, every
# script runs.
#
# Prints one line per script, `PASS sNNN` or `FAIL sNNN`, which the suite's regex parser reads, and
# keeps each failing script's output after its FAIL line. Exits non-zero if any failed. A change
# that selects no script prints `NONE`, which the suite's pass_regex does not match: the run
# executed nothing, so it proves nothing and the daemon records the suite as not selected (#2374).
#
# Order: the scripts start in the order the selection names them (the daemon writes the change's own
# first), so a budget cut falls on the last ones it cares about.
#
# Side by side (#3879): MASON_EXIT_JOBS=N (default 1) runs up to N scripts at a time; each prints its
# lines when it ends. A script with the line `# mason: alone` cannot share the machine or the checkout:
# it starts when nothing else runs, and nothing starts until it ends. With N over 1 the run also
# prints `exit-scripts: side by side: at most N at a time, M ran together`.
#
# Time budget: MASON_RUN_BUDGET_S (set by the daemon to the run's limit, counted from when the
# command starts) is the time this run has. Before each script the runner checks what is left
# (budget, minus the time used, minus a margin of MASON_RUN_BUDGET_MARGIN_S, default 120); a script
# that starts gets at most that long; when less than MASON_RUN_BUDGET_FLOOR_S (default 60) is left,
# no more start, and each script not run is `FAIL sNNN (not run: out of time; ...)`, so the run ends
# red with the passes listed instead of being killed with no verdict.
#
# A script killed at the per-script limit (#1291): in an agent's check (MASON_EXIT_IN_CHECK=1, set
# by the daemon) it is `NOT RUN sNNN (over N s, too slow for a check)`, counted as not run, and
# does not make the run red. Anywhere else (a test step, a landing run) it is `FAIL sNNN (over N s)`.
# A script cut short because the run's time budget left it less than the limit proved nothing (it
# was only slow, or the runner was busy): it is `FAIL sNNN (not run: out of time; cut at the run's
# time budget after N s ...)`, counted as not run like the scripts that never started, so a base or
# landing run holds and runs again instead of being read as a red script. Only the script's own limit
# kills it as `FAIL sNNN (over N s)`.
#
# MASON_TESTS_ALREADY_RAN (set by the daemon when the cargo-workspace suite runs in the same check
# or test step, #1291) is read by the scripts themselves: they leave out their own cargo-test parts.
#
# Passes kept between runs: with MASON_EXIT_CACHE=1 (an agent's run_check sets it; a test step and a
# landing run never do, so a gate counts only what it ran itself) and MASON_TASK_CACHE set to an
# existing directory, each PASS is recorded under it, keyed by the script's path and
# content, MASON_EXIT_REPEAT, MASON_TESTS_ALREADY_RAN and the tree (HEAD, the uncommitted diff, untracked files). A later run
# on the same tree prints `PASS sNNN (cached)` for it. A FAIL is never recorded.
# Off this Mac (#1252) a node or GitHub runner has neither the directory nor the tree, so the
# coordinator keeps the passes: with MASON_EXIT_CACHE=1, MASON_EXIT_TREE_KEY (its key of the tree it
# sent) and MASON_EXIT_PASSES (the keys it kept, space-separated), a script whose key is listed
# prints `PASS sNNN (cached)`, and each script that passes here prints `MASON-EXIT-KEY <key>`, which
# the coordinator reads and removes from the output. The keys are made as above, from the given tree.
# Scripts marked `# mason: cargo-only` (#1281) hold nothing but `cargo test` lines. When the daemon
# ran the cargo suite beside this run, that run also ran those lines (scripts/cargo-only.sh run) and
# MASON_CARGO_ONLY_PASSED lists the scripts whose tests passed: each prints
# `PASS sNNN (from cargo-workspace)` and does not run. One not listed (its tests failed or did not
# run, the cargo suite was reused, or the run was elsewhere) runs whole, as before. The landing run
# never gets the variable and runs every script whole.
# MASON_CARGO_ONLY_DEFER=1 (a test step that started this run at the same time as the cargo suite,
# #1582): the list of passed scripts does not exist yet, so each marked script prints
# `PASS sNNN (deferred to cargo-workspace)` and does not run; the daemon rewrites that line when the
# cargo run ends (PASS "(from cargo-workspace)"). When the cargo run did not pass one of them, the
# daemon runs this suite again after it, with MASON_CARGO_ONLY_PASSED, so that script runs here.
# Each script that runs prints `MASON-EXIT-TIME sNNN <seconds>` (#1277); the daemon feeds these to
# scripts/record-exit-weights.sh, which keeps the weights file the shard plan reads.
# MASON_CARGO_RUN_LOG (decision 2751): a file of the libtest lines of a cargo-workspace run on this
# very tree. A valid marked script whose every cargo line it covers (a filter must match a passing
# name and no failed or ignored one) prints `PASS sNNN (from cargo-workspace)` and does not run; the
# cargo shim answers single covered `cargo test` calls of any other script. An empty or absent file
# changes nothing.
# Scripts that need a real service, person or device (`sNN-real.sh`, `sNN-manual.sh`) are skipped,
# as scripts/run-exit-scripts.sh skips them.
set -uo pipefail
# The budget counts from here, selection included.
SECONDS=0
here=$(cd "$(dirname "$0")" && pwd)
cd "$(git rev-parse --show-toplevel)"
# The run_check's CPU reading is the machine's; a script that drives the gate sets its own file.
cpu=$(mktemp); echo 0 > "$cpu"; printf 'cpu_file=%s\n' "$cpu" > "$cpu.cfg"; export MASON_TEST_CONFIG="$cpu.cfg"
# A changed repetition script (s80, s99, s169, ...) proves a test stable by repeating it; once is
# enough to prove the edit still runs, and the full count would outlast the step (s668).
export MASON_EXIT_REPEAT=${MASON_EXIT_REPEAT:-1}
# A `cargo test` that runs no test fails its script (decision 2657): a shim first on PATH.
shimdir=$(mktemp -d)
# Each started script's output and result, by its number in the run.
jobdir=$(mktemp -d)
trap 'rm -f "$cpu" "$cpu.cfg"; rm -rf "$shimdir" "$jobdir"' EXIT
real_cargo=$(command -v cargo)
if [ -n "$real_cargo" ] && bash "$here/cargo-only.sh" shim "$shimdir"; then
  # Inside another runner `cargo` is that runner's shim, which is not the real cargo.
  if bash "$here/cargo-only.sh" is-shim "$real_cargo"; then
    real_cargo=$(bash "$here/cargo-only.sh" real-cargo)
  fi
  export MASON_REAL_CARGO=$real_cargo PATH="$shimdir:$PATH"
fi
# MASON_CARGO_RUN_LOG (decision 2751): the libtest lines of a cargo-workspace run on this very tree.
# Read here and not passed on; the shim gets its own copy, and counts the lines it answers.
run_log=${MASON_CARGO_RUN_LOG:-}
unset MASON_CARGO_RUN_LOG MASON_CARGO_SHIM_LOG MASON_CARGO_SHIM_COUNT
shim_count=
if [ -n "$run_log" ] && [ -s "$run_log" ]; then
  shim_count=$(mktemp)
  export MASON_CARGO_SHIM_LOG=$run_log MASON_CARGO_SHIM_COUNT=$shim_count
else
  run_log=
fi
fail=0; n=0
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

# The script this shell is running and its time watcher (each side-by-side worker has its own).
script_pid=
watcher=
# Ends both: an interrupted run, a step the daemon stops, or a worker the runner stops.
stop_script() {
  trap '' INT TERM HUP
  [ -z "$script_pid" ] || reap_group "$script_pid"
  if [ -n "$watcher" ]; then pkill -P "$watcher" 2>/dev/null; kill "$watcher" 2>/dev/null; fi
}
# run_limited SCRIPT SECONDS LOG: runs the script with its output in LOG; 124, with killed=1, when it was
# killed for time (a script may itself exit 124). The script leads a process group of its own, and
# nothing it started is left when this returns, however it ended: a `cargo test` two levels down
# that outlives its script keeps running for hours and holds its test world.
run_limited() {
  local s=$1 secs=$2 out=$3 flag= rc
  killed=0
  set -m
  bash "$s" </dev/null > "$out" 2>&1 & script_pid=$!
  set +m
  if [ "$secs" -gt 0 ] 2>/dev/null; then
    flag=$(mktemp); rm -f "$flag"
    ( trap - EXIT; sleep "$secs"; if kill -0 "$script_pid" 2>/dev/null; then : > "$flag"; reap_group "$script_pid"; fi ) </dev/null >/dev/null 2>&1 &
    watcher=$!
  fi
  wait "$script_pid"; rc=$?
  if [ -n "$watcher" ]; then
    # A watcher that is ending the script is left to finish: it knows processes that are init's by now.
    if [ ! -e "$flag" ]; then pkill -P "$watcher" 2>/dev/null; kill "$watcher" 2>/dev/null; fi
    wait "$watcher" 2>/dev/null
    watcher=
  fi
  reap_group "$script_pid"
  script_pid=
  if [ -n "$flag" ] && [ -e "$flag" ]; then rm -f "$flag"; killed=1; return 124; fi
  return $rc
}
# The scripts the daemon selected (scripts/select-exit-scripts.sh, decision 1658).
# The selector is read from this helper'"'"'s own directory, so a helper run inside another repository still finds it (s716).
if [ -n "${MASON_EXIT_ONLY:-}" ]; then
  # MASON_EXIT_ONLY="scripts/exit/sA.sh scripts/exit/sB.sh": a check of a task whose testing the
  # owner skipped runs only the scripts the change adds or edits.
  selected=
  for s in $MASON_EXIT_ONLY; do [ -e "$s" ] && selected="$selected $s"; done
else
  selected=$(bash "$here/select-exit-scripts.sh") || { echo "FAIL select-exit-scripts"; exit 1; }
fi
# MASON_EXIT_SHARD=i/n (a GitHub shard, s843): every shard computes the same selection, and
# scripts/run-exit-scripts.sh splits the selected scripts only, heaviest first onto the lightest
# shard (measured weights, #1277), so the shards carry about the same load; every selected script
# runs on exactly one shard.
if [ -n "${MASON_EXIT_SHARD:-}" ]; then
  runnable=
  for s in $selected; do
    case "$s" in *-real.sh|*-manual.sh) continue ;; esac
    runnable="$runnable $s"
  done
  mine=$(MASON_EXIT_PLAN=1 MASON_EXIT_SELECTED="$runnable" bash "$here/run-exit-scripts.sh") || { echo "FAIL exit-shard-plan"; exit 1; }
  # The plan is in name order; the shard runs its scripts in the selection's order.
  mine=" $(printf '%s\n' "$mine" | tr '\n' ' ') "
  selected=
  for s in $runnable; do
    case "$mine" in *" $s "*) selected="$selected $s" ;; esac
  done
fi
# The list is this run's own. A script that drives this runner in a scratch repository (s843) must
# select its own scripts, not look there for the ones named here.
unset MASON_EXIT_ONLY
# Read here and not passed on: a script that drives this runner itself is not in the agent's check.
in_check=${MASON_EXIT_IN_CHECK:-}
unset MASON_EXIT_IN_CHECK
# The selection is made: what it was made from is not passed on either. A script that drives this
# runner in a scratch repository would take this run's list or shard and select nothing there.
unset MASON_EXIT_SELECTION_FILE MASON_EXIT_ONLY MASON_EXIT_SHARD
# One script must not use a whole run: over the limit it is killed and reported, the rest still run (s843).
limit=${MASON_EXIT_SCRIPT_LIMIT_S:-900}
budget=${MASON_RUN_BUDGET_S:-}
margin=${MASON_RUN_BUDGET_MARGIN_S:-120}
floor=${MASON_RUN_BUDGET_FLOOR_S:-60}
case "$budget" in ''|*[!0-9]*) budget= ;; esac
case "$margin" in ''|*[!0-9]*) margin=120 ;; esac
case "$floor" in ''|*[!0-9]*) floor=60 ;; esac
# hash_stdin: the SHA-256 of stdin (macOS shasum, else GNU sha256sum).
hash_stdin() {
  if command -v shasum >/dev/null 2>&1; then shasum -a 256 | cut -d' ' -f1; else sha256sum | cut -d' ' -f1; fi
}
# The cache: only for an existing directory MASON gave this task, and only in a real checkout.
cache=
tree_key=
if [ "${MASON_EXIT_CACHE:-}" = 1 ] && [ -n "${MASON_TASK_CACHE:-}" ] && [ -d "$MASON_TASK_CACHE" ] && [ ! -f .mason/changed-files.txt ]; then
  tree_key=$(
    {
      git rev-parse HEAD 2>/dev/null
      git diff HEAD --binary 2>/dev/null
      git ls-files -o --exclude-standard 2>/dev/null | while IFS= read -r f; do
        printf '%s\n' "$f"
        if [ -f "$f" ]; then hash_stdin < "$f"; fi
      done
    } | hash_stdin
  ) || tree_key=
  if [ -n "$tree_key" ] && mkdir -p "$MASON_TASK_CACHE/exit-scripts-pass" 2>/dev/null; then
    cache="$MASON_TASK_CACHE/exit-scripts-pass"
  fi
fi
remote_passes=
if [ "${MASON_EXIT_CACHE:-}" = 1 ] && [ -n "${MASON_EXIT_TREE_KEY:-}" ] && [ -z "$cache" ]; then
  tree_key=$MASON_EXIT_TREE_KEY
  remote_passes=" ${MASON_EXIT_PASSES:-} "
fi
cache_file() { # cache_file SCRIPT: the record that this script passed on this tree
  # A pass without the cargo parts is not a pass for a run that runs them (#1291).
  printf '%s\n' "$1" "$(hash_stdin < "$1")" "$(hash_stdin < "$here/../docs/exit-scripts/cargo-manifest.txt" 2>/dev/null)" "$tree_key" "${MASON_EXIT_REPEAT:-}" "${MASON_TESTS_ALREADY_RAN:+tests-ran}" | hash_stdin
}
# The cache settings are this run's own. A script that drives this runner itself (s759) must not
# take them, or its inner run prints `MASON-EXIT-KEY` lines too (#1291).
unset MASON_EXIT_CACHE MASON_EXIT_TREE_KEY MASON_EXIT_PASSES
from_cargo=" ${MASON_CARGO_ONLY_PASSED:-} "
defer_cargo_only=${MASON_CARGO_ONLY_DEFER:-}
unset MASON_CARGO_ONLY_PASSED MASON_CARGO_ONLY_EXTRAS MASON_CARGO_ONLY_DEFER
answered=0
passed=0; failed=0; notrun=0; out_of_time=0
left=
jobs=${MASON_EXIT_JOBS:-1}
case "$jobs" in ''|*[!0-9]*) jobs=1 ;; esac
[ "$jobs" -ge 1 ] || jobs=1
# This run's own setting: a script that drives this runner itself stays one at a time.
unset MASON_EXIT_JOBS
# The scripts in flight, by number; j_* hold what settling each one needs.
flying=; inflight=0; peak=0
j_pid=(); j_id=(); j_this=(); j_ckey=(); j_rkey=()
# A signal does not reach the scripts' own groups, so it is passed on: to the workers, which end
# theirs, and to the script this shell runs itself.
interrupted() {
  local i
  trap '' INT TERM HUP
  for i in $flying; do kill -TERM "${j_pid[i]}" 2>/dev/null; done
  stop_script
  for i in $flying; do wait "${j_pid[i]}" 2>/dev/null; done
  exit "$1"
}
trap 'interrupted 130' INT
trap 'interrupted 143' TERM
trap 'interrupted 129' HUP
# run_one NUMBER SCRIPT SECONDS: runs it and leaves `rc killed seconds` in $jobdir/NUMBER.rc.
run_one() {
  local i=$1 s=$2 rc=0 t0=$SECONDS out="$jobdir/$1.log"
  run_limited "$s" "$3" "$out" || rc=$?
  # The cargo test lines moved to docs/exit-scripts/cargo-manifest.txt (#2882) are part of the script's
  # verdict: each row must match a passing test of the cargo run, or of its own `cargo test` when that run lacks it
  # (it may be narrowed to the change, #4309).
  if [ "$rc" -eq 0 ]; then
    MASON_CARGO_ONLY_RUN_LOG=$run_log bash "$here/cargo-only.sh" manifest --narrowed "$s" >> "$out" 2>&1 || rc=1
  fi
  printf '%s %s %s\n' "$rc" "$killed" "$((SECONDS - t0))" > "$jobdir/$i.rc"
}
# settle NUMBER: prints the verdict of a script that ended and counts it.
settle() {
  local i=$1 rc=1 cut=0 secs=0 id this ckey rkey out="$jobdir/$1.log"
  id=${j_id[i]}; this=${j_this[i]}; ckey=${j_ckey[i]}; rkey=${j_rkey[i]}
  if [ -s "$jobdir/$i.rc" ]; then read -r rc cut secs < "$jobdir/$i.rc"; fi
  # The measured time of a finished run, read by scripts/record-exit-weights.sh (#1277).
  echo "MASON-EXIT-TIME $id $secs"
  if [ "$rc" -eq 0 ]; then
    echo "PASS $id"
    passed=$((passed + 1))
    if [ -n "$ckey" ]; then : > "$ckey" 2>/dev/null; fi
    if [ -n "$rkey" ]; then echo "MASON-EXIT-KEY $rkey"; fi
    return
  fi
  if [ "$cut" -eq 1 ] && [ "$in_check" = 1 ] && [ "$this" = "$limit" ]; then
    echo "NOT RUN $id (over $this s, too slow for a check)"
    tail -n 30 "$out" | sed 's/^/    | /'
    notrun=$((notrun + 1))
    return
  fi
  if [ "$cut" -eq 1 ] && [ "$this" != "$limit" ]; then
    echo "FAIL $id (not run: out of time; cut at the run's time budget after $this s; run the check again to continue)"
    tail -n 30 "$out" | sed 's/^/    | /'
    notrun=$((notrun + 1))
    fail=1
    return
  fi
  if [ "$rc" -eq 124 ]; then echo "FAIL $id (over $this s)"; else echo "FAIL $id"; fi
  tail -n 30 "$out" | sed 's/^/    | /'
  failed=$((failed + 1))
  fail=1
}
# Waits for one of the scripts in flight to end and settles it (bash 3.2 has no `wait -n`).
reap_one() {
  local i ended= still=
  while [ -z "$ended" ]; do
    for i in $flying; do
      if [ -s "$jobdir/$i.rc" ] || ! kill -0 "${j_pid[i]}" 2>/dev/null; then ended=$i; break; fi
    done
    [ -n "$ended" ] || sleep 0.2
  done
  wait "${j_pid[ended]}" 2>/dev/null
  for i in $flying; do [ "$i" = "$ended" ] || still="$still $i"; done
  flying=$still
  inflight=$((inflight - 1))
  settle "$ended"
}
for s in $selected; do
  case "$s" in
    *-real.sh|*-manual.sh) continue ;;
  esac
  [ -e "$s" ] || continue
  id=$(basename "$s" .sh)
  n=$((n + 1))
  case "$from_cargo" in
    *" $id "*)
      # Checked again here: a mark that no longer holds is not trusted.
      if bash "$here/cargo-only.sh" valid "$s"; then
        echo "PASS $id (from cargo-workspace)"
        passed=$((passed + 1)); answered=$((answered + 1))
        continue
      fi ;;
  esac
  if [ -n "$run_log" ] && MASON_CARGO_RUN_LOG=$run_log bash "$here/cargo-only.sh" covers "$s"; then
    echo "PASS $id (from cargo-workspace)"
    passed=$((passed + 1)); answered=$((answered + 1))
    continue
  fi
  if [ "$defer_cargo_only" = 1 ] && bash "$here/cargo-only.sh" valid "$s"; then
    # The cargo suite is still running beside this run (#1582): the daemon settles this line from
    # the cargo run's `cargo-only/sNNN` result, or turns it into a FAIL.
    echo "PASS $id (deferred to cargo-workspace)"
    passed=$((passed + 1))
    continue
  fi
  ckey=
  rkey=
  if [ -n "$remote_passes" ]; then
    rkey=$(cache_file "$s")
    case "$remote_passes" in
      *" $rkey "*)
        echo "PASS $id (cached)"
        passed=$((passed + 1))
        continue ;;
    esac
  fi
  if [ -n "$cache" ]; then
    ckey="$cache/$(cache_file "$s")"
    if [ -e "$ckey" ]; then
      echo "PASS $id (cached)"
      passed=$((passed + 1))
      continue
    fi
  fi
  # Wait for room first: what is left of the budget is read when the script starts.
  alone=0
  if [ "$jobs" -gt 1 ] && grep -qxF '# mason: alone' "$s"; then
    alone=1
    while [ "$inflight" -gt 0 ]; do reap_one; done
  fi
  while [ "$inflight" -ge "$jobs" ]; do reap_one; done
  this=$limit
  if [ -n "$budget" ]; then
    left=$((budget - SECONDS - margin))
    if [ "$left" -lt "$floor" ]; then out_of_time=1; fi
    if [ "$out_of_time" -eq 1 ]; then
      echo "FAIL $id (not run: out of time; run the check again to continue)"
      notrun=$((notrun + 1))
      fail=1
      continue
    fi
    # The script gets at most what is left, so this runner ends before the daemon's kill.
    if ! [ "$this" -gt 0 ] 2>/dev/null || [ "$left" -lt "$this" ]; then this=$left; fi
  fi
  j_id[n]=$id; j_this[n]=$this; j_ckey[n]=$ckey; j_rkey[n]=$rkey
  if [ "$jobs" -eq 1 ] || [ "$alone" -eq 1 ]; then
    [ "$peak" -gt 0 ] || peak=1
    run_one "$n" "$s" "$this"
    settle "$n"
  else
    ( trap - EXIT; flying=; trap 'stop_script; exit 143' INT TERM HUP; run_one "$n" "$s" "$this" ) &
    j_pid[n]=$!
    flying="$flying $n"
    inflight=$((inflight + 1))
    [ "$inflight" -le "$peak" ] || peak=$inflight
  fi
done
while [ "$inflight" -gt 0 ]; do reap_one; done
if [ "$n" -eq 0 ]; then
  echo "NONE"
elif [ -n "$run_log" ]; then
  # Rows of deleted scripts are answered from the cargo run's log as well (#2882).
  if ! mout=$(MASON_CARGO_ONLY_RUN_LOG=$run_log bash "$here/cargo-only.sh" manifest --retired 2>&1); then
    echo "FAIL cargo-manifest-retired"
    printf '%s\n' "$mout" | tail -n 30 | sed 's/^/    | /'
    fail=1
  fi
fi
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
if [ "$jobs" -gt 1 ]; then
  echo "exit-scripts: side by side: at most $jobs at a time, $peak ran together"
fi
if [ -n "$budget" ]; then
  echo "exit-scripts: $passed passed, $failed failed, $notrun not run (time budget $budget s)"
fi
exit $fail
