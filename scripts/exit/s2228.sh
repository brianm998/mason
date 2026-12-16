#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2228 exit test (task 2186): the daemon sends each account's label, card level and hover text.
#  1. The pure rules: the level of every kind, the run-out projection, credit left and the cycle
#     reset, and `label` in providers.toml (parse, refusals, round trip through the add edit).
#  2. A scratch daemon with a providers.toml of one labelled account and one without a label:
#     `mason usage --json` gives the label (the name when there is none), a level and its text.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2228.md

echo "== 1. the rules"
cargo test -q -p mason-daemon --lib -- provider_level:: pressure:: providers::

echo "== 2. a scratch daemon"
root=$(mktemp -d /tmp/mason-s2228.XXXXXX); daemon=""
cleanup() { [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true; rm -rf "$root"; }
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config -p mason-daemon -p mason-pipeline --bins
bin=$PWD/target/debug
mkdir -p "$root/d" "$root/c"
cat > "$root/c/providers.toml" <<'TOML'
# SPDX-License-Identifier: GPL-3.0-or-later
[provider.claude_api_key]
label = "Claude API"
adapter = "claude"
billing = "api"
monthly_budget_usd = 50

[provider.plan]
adapter = "claude"
billing = "subscription"
TOML
export MASON_NO_MDNS=1
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --sweep-ms 3600000 2>>"$root/masond.log" &
daemon=$!
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
until m status >/dev/null 2>&1; do
  kill -0 "$daemon" 2>/dev/null || { cat "$root/masond.log" >&2; exit 1; }
  sleep 0.1
done
m usage --json > "$root/usage.json"
python3 -I - "$root/usage.json" <<'PY'
import json, sys
v = json.load(open(sys.argv[1]))
def get(p, snake):
    parts = snake.split("_")
    camel = parts[0] + "".join(x.title() for x in parts[1:])
    return p.get(snake, p.get(camel, ""))
by = {p["name"]: p for p in v["providers"]}
assert set(by) == {"claude_api_key", "plan"}, by.keys()
levels = {"ok", "low", "extra", "full", "waiting", "paused", "down", "not_logged_in", "unknown"}
for name, label in [("claude_api_key", "Claude API"), ("plan", "plan")]:
    p = by[name]
    assert get(p, "label") == label, (name, get(p, "label"))
    assert get(p, "level") in levels, (name, get(p, "level"))
    assert get(p, "level_text"), (name, "no level_text")
    print(f"   {name}: label {get(p, 'label')!r}, level {get(p, 'level')}: {get(p, 'level_text')}")
# Nothing reported by the plan yet: unknown. The api account has its budget left in full.
assert get(by["plan"], "level") == "unknown", get(by["plan"], "level")
spend = by["claude_api_key"].get("spend", {})
assert get(spend, "has_budget_left") is True, spend
assert float(get(spend, "budget_left_usd")) == 50.0, spend
PY
echo "s2228 exit test passed"
