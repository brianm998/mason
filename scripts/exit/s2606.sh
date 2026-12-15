#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2606 exit test (#2588): the RELEASES view carries every project.
# A real masond with two registered projects: `alpha` has a release train, `beta` has none.
# A fresh subscription that names no project gets both in `ReleasesView.projects`: alpha
# CONFIGURED with a train, beta NONE with no trains. Not covered: the monitors' drawing.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
root=$(mktemp -d /tmp/mason-s2606.XXXXXX); daemon=""
cleanup() { [ -n "$daemon" ] && kill -9 "$daemon" 2>/dev/null || true; rm -rf "$root"; }
trap cleanup EXIT
grep -q '^Summary: ' docs/stages/s2606.md
cargo build -q --features mason-daemon/test-config --workspace --bins
bin=target/debug
m() { "$bin/mason" --data-dir "$root/d" --config-dir "$root/c" "$@"; }
fail() { echo "FAILED: $*" >&2; tail -20 "$root/masond.log" >&2; exit 1; }
port() { python3 -I -c "import json,sys; print(json.load(open(sys.argv[1]))['port'])" "$root/d/daemon.json"; }
view() { cargo run -q -p mason-conformance -- releases-projects --port "$(port)" --data-dir "$root/d"; }

mkdir -p "$root/c/projects" "$root/d"
for n in alpha beta; do
  mkdir -p "$root/$n"
  git -C "$root/$n" init -q -b main
  git -C "$root/$n" -c user.name=t -c user.email=t@t commit -q --allow-empty -m base
  printf 'path = "%s"\nbase = "main"\ntest = "true"\n' "$root/$n" > "$root/c/projects/$n.toml"
done
mkdir -p "$root/alpha/.mason"
cat > "$root/alpha/.mason/release.toml" <<'TOML'
# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1

[[train]]
name = "scratch"
tag = "v{version}-{build}"
provider = "script"

[train.build]
input = "BUILD"

[train.script]
command = "scripts/release.sh"
TOML
git -C "$root/alpha" add -A
git -C "$root/alpha" -c user.name=t -c user.email=t@t commit -q -m "release train"

"$bin/masond" --port 0 --data-dir "$root/d" --config-dir "$root/c" \
  --heartbeat-ms 100 --sweep-ms 3600000 2>>"$root/masond.log" &
daemon=$!
until m status >/dev/null 2>&1; do kill -0 "$daemon" || { cat "$root/masond.log" >&2; exit 1; }; sleep 0.1; done

# The accounting snapshot is recomputed on events: filing a task is one.
m task add "Held" --project beta --body "x" --proposed >/dev/null
# The snapshot is worked out on a refresh thread: wait for alpha's train to appear.
ok=""
for _ in $(seq 1 60); do
  out=$(view)
  if echo "$out" | grep -q '^alpha SETUP_CONFIGURED 1$'; then ok=1; break; fi
  sleep 1
done
[ -n "$ok" ] || fail "alpha never showed as configured with one train: $out"
echo "$out" | grep -q '^beta SETUP_NONE 0$' || fail "beta is not NONE with no trains: $out"
[ "$(echo "$out" | wc -l | tr -d ' ')" = 2 ] || fail "expected exactly two entries: $out"
echo "OK s2606"
