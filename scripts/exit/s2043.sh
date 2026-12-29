#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Intake candidates (s2043) exit test: a real masond against fake-github lists the outsider's
# unlabelled issue (on page 2 of the listing) as a candidate and none of the `pipe:*` ones.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2043.XXXXXX); daemon=""; gh=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  [ -n "$gh" ] && kill -9 "$gh" 2>/dev/null || true
  rm -rf "$root"
}
trap cleanup EXIT
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=target/debug
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { echo "FAILED: $*" >&2; tail -20 "$root/masond.log" >&2; exit 1; }

mkdir -p "$root/gh" "$root/c/projects"
python3 - "$root/gh/issues.json" <<'PY'
import json, sys
out = []
# 120 newer pipeline issues, then one old outsider issue that lands on page 2.
for n in range(2, 122):
    out.append({"number": n, "node_id": f"I_{n}", "title": f"pipeline {n}", "body": "x", "state": "open",
                "user": {"login": "pipeline-bot"}, "labels": [{"name": "pipe:failed"}],
                "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z"})
out.append({"number": 1, "node_id": "I_1", "title": "Please add dark mode", "body": "x", "state": "open",
            "user": {"login": "outsider"}, "labels": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"})
json.dump(out, open(sys.argv[1], "w"))
PY
echo '{}' > "$root/gh/deps.json"
"$bin/fake-github" "$root/gh" "$root/gh.port" 2>"$root/gh.log" & gh=$!
until [ -s "$root/gh.port" ]; do sleep 0.05; done
port=$(cat "$root/gh.port")
git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
echo base > "$root/repo/base.txt"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm base
git -C "$root/repo" push -q origin main
cat > "$root/c/projects/intake.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"

[tracker]
kind = "github"
api = "http://127.0.0.1:$port"
repo = "o/r"
token = "env:FAKE_GITHUB_TOKEN"
interval_s = 300
ignore_labels = ["pipe:*"]
TOML
export FAKE_GITHUB_TOKEN=recorded-test-token
"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --owner "${USER:-owner}" 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1

end=$((SECONDS + 60))
until [ "$(m intake list --json 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["candidates"]))')" = 1 ]; do
  [ $SECONDS -lt $end ] || fail "no candidate appeared: $(m intake list 2>&1)"
  sleep 0.3
done
nums=$(m intake list --json | python3 -c 'import json,sys; print([c["number"] for c in json.load(sys.stdin)["candidates"]])')
[ "$nums" = "[1]" ] || fail "expected only issue 1, got $nums"
m intake list | grep -q "filed by an outsider and not labelled" || fail "the reason is missing"
echo "ok: s2043"
