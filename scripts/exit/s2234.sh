#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2234 exit test: `mason check --explain` (#2203). A real masond with a fixture project whose test
# step has three suites and an impact map. `mason check --explain --paths src/a.rs` lists `fast`
# as selected with the reason `path` (src/a.rs by the glob src/**), leaves `docs` and `late` out
# with their reasons, and runs nothing.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2234.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  target/debug/step-host-ctl reap "$root/d/h" >/dev/null 2>&1 || true
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
. scripts/lib/test-config.sh
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { echo "FAILED: $*" >&2; tail -30 "$root/masond.log" >&2 || true; exit 1; }
export MASON_NO_MDNS=1
unset MASON_NODE MASON_TASK

echo "== setup: a repository with a test step of three suites, and a daemon"
mkdir -p "$root/c/projects"
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
mkdir -p "$root/repo/.mason" "$root/repo/src" "$root/repo/docs"
cat > "$root/repo/.mason/mason.toml" <<'TOML'
schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["fast", "docs", "late"]
on_red = "develop"
max_rounds = 1
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.fast]
command = "echo RAN-FAST >> ran.txt; echo 1..1; echo ok 1 fast"
parser = "tap"
min_tests = 1
level = "unit"

[suite.docs]
command = "echo RAN-DOCS >> ran.txt; echo 1..1; echo ok 1 docs"
parser = "tap"
min_tests = 1
level = "unit"

[suite.late]
command = "echo RAN-LATE >> ran.txt; echo 1..1; echo ok 1 late"
parser = "tap"
min_tests = 1
level = "nightly"

[binding.unit]
when = ["development", "test_step"]

[impact]
"src/**" = ["fast", "late"]
"docs/**" = ["docs"]
TOML
echo a > "$root/repo/src/a.rs"
echo d > "$root/repo/docs/d.md"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm "base"
git -C "$root/repo" push -q origin main
git -C "$root/repo" fetch -q origin
cat > "$root/c/projects/scratch.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "false"
TOML
echo 0 > "$root/cpu"
MASON_TEST_CONFIG="$(test_config cpu_file="$root/cpu")" \
  "$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>>"$root/masond.log" &
daemon=$!
end=$((SECONDS + 120))
until m status >/dev/null 2>&1; do
  kill -0 "$daemon" || fail "masond exited"
  [ $SECONDS -lt $end ] || fail "masond did not answer"
  sleep 0.1
done

echo "== mason check --explain --paths src/a.rs"
out=$(cd "$root/repo" && m check --explain --paths src/a.rs) || fail "mason check --explain failed: $out"
echo "$out"
echo "$out" | grep -E '^  run  fast +path: the impact map selects it$' >/dev/null || fail "fast is not listed as selected by path"
echo "$out" | grep -F '         src/a.rs (impact src/**)' >/dev/null || fail "the reason does not name src/a.rs and its glob"
echo "$out" | grep -E '^  skip docs +not-selected' >/dev/null || fail "docs is not listed as left out"
echo "$out" | grep -E '^  skip late +not-bound' >/dev/null || fail "late is not listed as not bound"

echo "== the same as JSON"
json=$(cd "$root/repo" && m check --explain --json --paths src/a.rs) || fail "--json failed"
python3 -I -c '
import json, sys
j = json.loads(sys.argv[1])
sel = [s["suite"] for s in j["suites"] if s["selected"]]
assert sel == ["fast"], sel
fast = j["suites"][0]
assert fast["reason"] == "path", fast
assert fast["paths"] == [{"path": "src/a.rs", "glob": "src/**"}], fast
assert j["paths_from"] == "--paths", j
' "$json" || fail "the JSON answer is not as expected: $json"

[ ! -e "$root/repo/ran.txt" ] || fail "--explain ran a suite: $(cat "$root/repo/ran.txt")"
echo "PASS s2234"
