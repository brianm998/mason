#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The `regression` suite (decision 2756, amended by 2989 and 3035): reads .mason/regression-tests.txt,
# groups its lines by cargo selector (everything before `--`), builds every target once with one
# `--no-run --message-format=json` call (cargo's progress streams as it builds), then runs each
# group once by executing the test binary that call built, with the union of its test names (a line
# with no names runs the whole target) and `--exact` where a line asked for it, from the package's
# directory. No later cargo call compiles anything. Each group's output streams as it is produced;
# the script prints the `test NAME ... ok` lines, which the suite's regex parser reads. A line whose cargo call fails without any failed test (a build error, a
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

tmp="$(mktemp -d "${TMPDIR:-/tmp}/regression.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

# One build of every target. Cargo's progress (stderr) goes to our stdout as it comes; the JSON
# messages (stdout) go to a file, from which python lists each test executable.
echo "regression: building every target once"
set -f
eval "$* --no-run --message-format=json$(for p in $pkgs; do printf ' -p %s' "$p"; done)$targets" 2>&1 >"$tmp/build.json"
build_st=$?
set +f
[ "$build_st" -ne 0 ] && echo "regression: the build exited $build_st; groups whose binary was not built fail below"

# pkg <TAB> kind (lib|bin|test) <TAB> target name <TAB> executable <TAB> package directory
python3 -I - "$tmp/build.json" >"$tmp/bins.tsv" <<'PY'
import json, os, re, sys
names = {}
def pkg_name(mp, pid):
    if mp not in names:
        n = None
        try:
            for l in open(mp):
                m = re.match(r'\s*name\s*=\s*"([^"]+)"', l)
                if m:
                    n = m.group(1)
                    break
        except OSError:
            pass
        if n is None:
            m = re.search(r'#([^@]+)@', pid) or re.match(r'(\S+) ', pid)
            n = m.group(1) if m else pid
        names[mp] = n
    return names[mp]
for line in open(sys.argv[1], errors="replace"):
    try:
        m = json.loads(line)
    except ValueError:
        continue
    if m.get("reason") != "compiler-artifact" or not m.get("executable"):
        continue
    if not (m.get("profile") or {}).get("test"):
        continue
    kinds = m["target"]["kind"]
    kind = "test" if "test" in kinds else "bin" if "bin" in kinds else "lib"
    mp = m["manifest_path"]
    print("\t".join([pkg_name(mp, m.get("package_id", "")), kind, m["target"]["name"],
                     m["executable"], os.path.dirname(mp)]))
PY

rc=0
i=0
while [ "$i" -lt "${#gsel[@]}" ]; do
  sel="${gsel[$i]}"
  first="${gfirst[$i]}"
  # The selector's package and target kind.
  set -f
  want_pkg=""
  want_kind=""
  want_name=""
  prev=""
  for w in $sel; do
    case "$prev" in
      -p) want_pkg="$w" ;;
      --test) want_kind="test"; want_name="$w" ;;
    esac
    case "$w" in
      --lib) want_kind="lib" ;;
      --bins) want_kind="bin" ;;
    esac
    prev="$w"
  done
  args=()
  if [ "${gwhole[$i]}" -eq 0 ]; then
    for w in ${gnames[$i]}; do args+=("$w"); done
    [ "${gexact[$i]}" -eq 1 ] && args+=(--exact)
  fi
  set +f
  : >"$tmp/group.out"
  found=0
  st=0
  while IFS="$(printf '\t')" read -r bpkg bkind bname bexe bdir; do
    [ "$bpkg" = "$want_pkg" ] && [ "$bkind" = "$want_kind" ] || continue
    [ -z "$want_name" ] || [ "$bname" = "$want_name" ] || continue
    found=1
    # Streamed to the log as it is produced, kept for the failure summary.
    if [ "${#args[@]}" -gt 0 ]; then
      (cd "$bdir" && CARGO_MANIFEST_DIR="$bdir" CARGO_PKG_NAME="$bpkg" CARGO_CRATE_NAME="$bname" "$bexe" "${args[@]}") 2>&1 | tee -a "$tmp/group.out"
    else
      (cd "$bdir" && CARGO_MANIFEST_DIR="$bdir" CARGO_PKG_NAME="$bpkg" CARGO_CRATE_NAME="$bname" "$bexe") 2>&1 | tee -a "$tmp/group.out"
    fi
    s=${PIPESTATUS[0]}
    [ "$s" -ne 0 ] && st=$s
  done <"$tmp/bins.tsv"
  if [ "$found" -eq 0 ]; then
    st=1
    echo "no test binary was built for: $sel" | tee -a "$tmp/group.out"
  fi
  if [ "$st" -ne 0 ]; then
    rc=1
    if ! grep -q ' \.\.\. FAILED' "$tmp/group.out"; then
      echo "test regression_line_$first ... FAILED"
      echo "line $first (cargo test $sel) exited $st:"
      tail -n 30 "$tmp/group.out"
    fi
  fi
  i=$((i + 1))
done
exit "$rc"
