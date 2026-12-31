#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# Stage 2837 exit test: `mason new --design --prompt-file <multi-paragraph file>` against a test
# daemon (scripted stand-in agent) opens a design-mode session whose first message holds every
# paragraph of the file; `--design --skeleton` is refused; the new in-chat commands answer.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2837.XXXXXX); daemon=""
e2e_env "$root"
cleanup() {
  [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true
  for hd in "$root"/d/h; do target/debug/step-host-ctl reap "$hd" >/dev/null 2>&1 || true; done
  rm -rf "$root"
}
trap cleanup EXIT

cargo build -q --workspace --bins
bin=target/debug
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }

git init -q --bare -b main "$root/origin.git"
git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
git -C "$root/repo" checkout -q -b main
echo scratch > "$root/repo/README"
git -C "$root/repo" add -A
git -C "$root/repo" -c user.name=t -c user.email=t@t commit -qm init
git -C "$root/repo" push -q origin main
mkdir -p "$root/c/projects" "$root/roots"
cat > "$root/script.json" <<'JSON'
{"steps": {"newproject": [[{"say": "Tell me more."}]]}}
JSON
cat > "$root/c/projects/scratch.toml" <<TOML
path = "$root/repo"
base = "main"
remote = "origin"
test = "true"
claude_bin = "$PWD/$bin/fake-claude"
[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
TOML

cat > "$root/design.md" <<'TXT'
The first paragraph says what hurts: notes get lost between devices.

The second paragraph gives the approach: a small Rust command line over plain files.

The third paragraph lists the open questions: sync, encryption, and search.
TXT

"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" --heartbeat-ms 100 --sweep-ms 3600000 --reload-interval-ms 200 --fetch-interval-ms 300 2>>"$root/masond.log" &
daemon=$!
daemon_wait "$daemon" "$root/masond.log" m status || exit 1

echo "== --design and --skeleton exclude each other"
if m new --design --skeleton </dev/null >"$root/both.out" 2>&1; then echo "both flags were accepted" >&2; exit 1; fi
grep -q 'exclude each other' "$root/both.out"

echo "== --design --prompt-file opens a design session"
printf '/spec\n/plan\n/quit\n' | m new --design --prompt-file "$root/design.md" > "$root/new.out" 2>&1 || { cat "$root/new.out" "$root/masond.log" >&2; exit 1; }
cat "$root/new.out"
id=$(sed -n 's/^New Project session #\([0-9]*\)\..*/\1/p' "$root/new.out" | head -1)
[ -n "$id" ] || { echo "no session id printed" >&2; exit 1; }
grep -q -- '--- spec: ' "$root/new.out"
grep -q -- '--- plan' "$root/new.out"

echo "== the session is in design mode and its first message holds every paragraph"
printf '/quit\n' | m new --resume "$id" > "$root/resume.out" 2>&1
grep -q 'design session: spec' "$root/resume.out"
m session show "$id" > "$root/session.out"
python3 -I - "$root/session.out" "$root/design.md" <<'PY'
import sys
shown = open(sys.argv[1]).read()
paras = [p.strip() for p in open(sys.argv[2]).read().split("\n\n") if p.strip()]
assert len(paras) == 3
for p in paras:
    assert p in shown, ("paragraph missing from the session", p)
PY
echo "s2837 OK"
