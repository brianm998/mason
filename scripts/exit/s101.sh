#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Warn before the stage and exit-script numbers run out (s101) exit test: a real masond with the
# scripted agent (fake-claude) and a bare origin.
#  1. A daemon whose ad-hoc range starts at 9960: a filed task takes s9960, and `mason alerts` shows
#     a `numbers` alert saying 39 are left (9999 - 9960), the highest and the ceiling.
#  2. A daemon starting well below (at 100) shows no such alert after a task takes s100.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
. scripts/lib/e2e.sh
e2e_root s101; root=$E2E_ROOT
e2e_on_exit() { target/debug/step-host-ctl reap "$root/d/h" >/dev/null 2>&1 || true; }
e2e_build --features mason-daemon/test-config --workspace --bins
bin=target/debug
. scripts/lib/test-config.sh
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() {
  echo "FAILED: $*" >&2
  if m alerts >&2 2>&1; then :; else echo "(mason alerts failed)" >&2; fi
  if [ -f "$root/masond.log" ]; then tail -20 "$root/masond.log" >&2; fi
  exit 1
}
add() { m task add "$1" --project web --body "${2:-do it}" | sed -n 's/^Filed task #\([0-9]*\) .*/\1/p'; }
num() { m task show "$1" | sed -n "s/^  number    $2 \([0-9]*\):.*/\1/p"; }
start_daemon() {
  e2e_daemon "$root/d" "$root/c" web
  daemon=$E2E_DAEMON_PID
}
stop_daemon() {
  if kill -0 "$daemon" 2>/dev/null; then kill "$daemon"; fi
  if wait "$daemon" 2>/dev/null; then :; else echo "daemon exited nonzero after SIGTERM" >&2; fi
  daemon=""
}
ci="git -c user.name=t -c user.email=t@t"

echo "== setup: a bare origin and a scripted agent"
e2e_repo "$root"
mkdir -p "$root/repo/.mason"
printf '# Repo\n' > "$root/repo/README.md"
cat > "$root/repo/.mason/mason.toml" <<'TOML'
schema = 1
start = "explore"

[step.explore]
type = "agent"
category = "exploring"
next = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
max_rounds = 1
on_red = "develop"
next = "land"

[step.land]
type = "landing"
category = "landing"
max_rounds = 3
on_red = "develop"
TOML
printf 'mode = "direct"\n' > "$root/repo/.mason/landing.toml"
e2e_base "$root"
mkdir -p "$root/c/projects"
cat > "$root/script.json" <<JSON
{"steps": {"explore": [[
  {"call": {"tool": "submit_plan", "args": {"summary": "x", "files": ["docs"], "approach": "x", "acceptance_criteria": ["x"]}}}
]]}}
JSON
cat > "$root/c/projects/web.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$PWD/$bin/fake-claude"
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML

admitting() { m status --json | grep -q '"admitting": true'; }
take() {  # a filed task takes its number
  # A young daemon admits nothing until its first definitions pass is over, or 30 s have passed.
  # Wait for that first, so the number's deadline below does not race it.
  wait_for 30 admitting || fail "the daemon never started admitting: $(m status --json 2>&1)"
  local t; t=$(add "$1" "x")
  has_number() { [ -n "$(num "$t" exit)" ]; }
  wait_for 30 has_number || fail "task #$t got no number"
  m pause --mode claims --for 1h >/dev/null
  echo "$t"
}

echo "== 1. range starts at 9960: the first task takes s9960 and the warning counts what is left"
MASON_TEST_CONFIG="$(test_config adhoc_exit_start=9960)" start_daemon
t=$(take "near the end")
[ "$(num "$t" exit)" = 9960 ] || fail "expected s9960, got $(num "$t" exit)"
has_numbers_alert() { m alerts | grep -q 'numbers'; }
wait_for 30 has_numbers_alert || fail "no numbers alert"
line=$(m alerts | grep 'numbers' | head -1)
echo "   $line"
echo "$line" | grep -q '39 stage and exit-script numbers left' || fail "wrong count: $line"
echo "$line" | grep -q 'highest handed out is 9960' || fail "no highest: $line"
echo "$line" | grep -q 'ceiling is 9999' || fail "no ceiling: $line"
echo "$line" | grep -q 'scripts/run-exit-scripts.sh' || fail "no pointer to the scripts: $line"
stop_daemon

echo "== 2. a daemon starting well below shows no warning"
rm -rf "$root/d" "$root/c/state" 2>/dev/null || true
MASON_TEST_CONFIG="$(test_config adhoc_exit_start=100)" start_daemon
t=$(take "far from the end")
[ "$(num "$t" exit)" = 100 ] || fail "expected s100, got $(num "$t" exit)"
# The number is taken (take waited for it) and the warning is computed from it when the alerts
# are asked for (attention.rs), so the absence can be read once `mason alerts` answers.
wait_for 10 m alerts
if m alerts | grep -q 'numbers'; then fail "a numbers alert with 9899 numbers left"; fi
echo "   no numbers alert with 9899 left"
echo "s101 OK"
