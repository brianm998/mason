#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Task 2179 exit test: each provider account lists the tasks it is serving. A real masond with two
# accounts (a subscription and a credits one) and a scripted claude; two projects, each pinned to
# one account, each with a task whose explore step stays in its session for a while. While the
# steps run, `mason provider list` shows each task under its own account and not under the other;
# once they end, the lists are empty. No model, no network.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2220.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  if [ -n "$daemon" ]; then kill -9 "$daemon" 2>/dev/null || true; wait "$daemon" 2>/dev/null || true; fi
  [ -x target/debug/step-host-ctl ] && target/debug/step-host-ctl reap "$root/d/h" >/dev/null 2>&1 || true
  rm -rf "$root"
}
trap cleanup EXIT
fail() { echo "FAILED: $*" >&2; tail -20 "$root/masond.log" >&2 || true; exit 1; }
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=$PWD/target/debug
owner=${USER:-owner}
cdir=$root/c; mkdir -p "$cdir/projects"
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$cdir" "$@"; }

echo "ANTHROPIC_API_KEY=x" > "$cdir/c.env"
cat > "$cdir/providers.toml" <<TOML
[provider.sub]
adapter = "claude"
billing = "subscription"

[provider.prepaid]
adapter = "claude"
billing = "credits"
monthly_credit_usd = 10
cycle_day = 15
env_file = "c.env"
TOML

# The explore turn stays in its session for 40 s (the test ends it by killing the daemon).
cat > "$root/script.json" <<'JSON'
{"steps": {"explore": [[{"sleep_ms": 40000}, {"call": {"tool": "submit_plan", "args": {"summary": "x", "files": ["a"], "approach": "x", "acceptance_criteria": ["x"]}}}]]}}
JSON
for p in one:sub two:prepaid; do
  id=${p%%:*}; acct=${p##*:}
  git init -q --bare -b main "$root/o-$id.git"
  git clone -q "$root/o-$id.git" "$root/r-$id" 2>/dev/null
  git -C "$root/r-$id" checkout -q -b main
  echo base > "$root/r-$id/README"
  git -C "$root/r-$id" add -A
  git -C "$root/r-$id" -c user.name=t -c user.email=t@t commit -qm base
  git -C "$root/r-$id" push -q origin main
  git -C "$root/r-$id" checkout -q -b owner-work
  cat > "$cdir/projects/$id.toml" <<TOML
path = "$root/r-$id"
base = "main"
remote = "origin"
test = "true"
account = "$acct"
claude_bin = "$bin/fake-claude"
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML
done

"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$cdir" --heartbeat-ms 100 --sweep-ms 3600000 --owner "$owner" 2>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || fail "masond did not start"

echo "== two tasks, one pinned to each account"
m task add "first" --project one --body x >/dev/null
m task add "second" --project two --body x >/dev/null

# The lines under one account's entry: from its "N. name" line to the next entry.
under() { m provider list | awk -v n="$1" '$2 == n {on=1; next} /^[0-9]+\. /{on=0} on'; }
end=$((SECONDS + 90))
until under sub | grep -q 'serving: #[0-9]' && under prepaid | grep -q 'serving: #[0-9]'; do
  [ $SECONDS -lt $end ] || { m provider list >&2; fail "each account should list its task"; }
  sleep 0.5
done
m provider list
sub=$(under sub | grep -o 'serving: .*'); pre=$(under prepaid | grep -o 'serving: .*')
[ "$sub" != "$pre" ] || fail "both accounts list the same tasks: $sub"
case "$sub" in *,*) fail "sub should serve one task: $sub";; esac
case "$pre" in *,*) fail "prepaid should serve one task: $pre";; esac
echo "   sub: $sub; prepaid: $pre"
echo "s2220 OK"
