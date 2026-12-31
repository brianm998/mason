#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Task 2182 exit test: every CLI run of a resumed step counts. A real masond with a credits
# account (monthly_credit_usd 10) and the scripted claude (fake-claude) runs a one-step pipeline.
# The develop step's first CLI run is stopped (status 143) and resumed; the resumed run reports
# $6 and finds its transcript gone, so the step continues in a fresh session that reports $6
# again and submits. $10 is above either run and below their sum: the account is held only if
# both runs count, and `mason task show` prints the summed tokens and cost under "ran on:".
# No model, no network.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
. "$(dirname "${BASH_SOURCE[0]}")/../lib/rm-tree.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2225.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  if [ -n "$daemon" ]; then kill -9 "$daemon" 2>/dev/null || true; wait "$daemon" 2>/dev/null || true; fi
  [ -x target/debug/step-host-ctl ] && target/debug/step-host-ctl reap "$root/d/h" >/dev/null 2>&1 || true
  rm_tree "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
owner=${USER:-owner}
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { echo "FAILED: $*" >&2; m task list >&2 2>&1 || true; tail -20 "$root/masond.log" >&2 || true; exit 1; }
ci="git -c user.name=t -c user.email=t@t"

echo "== setup: a one-agent-step pipeline, a credits account of \$10, a step that runs three times"
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
mkdir -p "$root/repo/.mason" "$root/c/projects"
cat > "$root/repo/.mason/mason.toml" <<'TOML'
schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
TOML
echo base > "$root/repo/README"
(cd "$root/repo" && git add -A && $ci commit -qm base && git push -q origin main)
git -C "$root/repo" checkout -q -b owner-work

printf 'ANTHROPIC_API_KEY=unused\n' > "$root/c/c.env"
cat > "$root/c/providers.toml" <<'TOML'
# SPDX-License-Identifier: GPL-3.0-or-later
[provider.prepaid]
adapter = "claude"
billing = "credits"
monthly_credit_usd = 10
cycle_day = 15
env_file = "c.env"
TOML
cat > "$root/script.json" <<'JSON'
{"steps": {"develop": [
  [{"init": "s2225"}, {"exit": 143}],
  [{"cost": {"usd": 6, "input": 1000, "output": 2000}},
   {"result": {"is_error": true, "text": "No conversation found with session ID: s2225"}}],
  [{"cost": {"usd": 6, "input": 1000, "output": 2000}},
   {"sh": "echo x > work.txt; git add -A; git -c user.name=t -c user.email=t@t commit -qm work"},
   {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "$HEAD"}}}]
]}}
JSON
cat > "$root/c/projects/p.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
account = "prepaid"
claude_bin = "$bin/fake-claude"
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML

"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || fail "masond did not start"

echo "== a task whose develop step runs the CLI three times under one attempt"
t=$(m task add "resumed step" --project p --body "do it" | sed -n 's/^Filed task #\([0-9]*\) .*/\1/p')
[ -n "$t" ] || fail "no task filed"

echo "== the credits account is held: \$6 + \$6 reached \$10"
end=$((SECONDS + 120))
until m provider list | grep -E '^[0-9]+\. prepaid ' | grep -q 'waiting'; do
  [ $SECONDS -lt $end ] || { m provider list >&2; m task show "$t" >&2 || true; fail "the credits account was not held"; }
  sleep 0.5
done
m provider list | grep -E '^[0-9]+\. prepaid '

echo "== mason task show prints the summed tokens and cost under \"ran on:\""
show=$(m task show "$t")
ran=$(echo "$show" | sed -n '/^ran on:/,$p')
echo "$ran"
line=$(echo "$ran" | grep -E '^  develop ' || true)
[ -n "$line" ] || fail "no develop line under ran on: $show"
case "$line" in
  *"in 2000 out 4000, \$12.0"*) ;;
  *) fail "ran on should show in 2000 out 4000 and \$12.0x: $line" ;;
esac
echo "s2225 OK"
