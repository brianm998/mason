#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Make the fixture of one published release: a store with a landed, a failed and a
# queued task, and the configuration files a user of that release has, all written by
# that release's own binaries with `fake-claude` as the agent.
# crates/store/tests/release_fixtures.rs and crates/daemon/tests/it/release_fixtures.rs
# open every directory it has made under crates/store/tests/fixtures/releases/.
#
#   crates/store/tests/fixtures/make-release-fixture.sh TAG [--bins DIR]
#
# Without --bins the tag is built from `git archive` in an empty directory, never from
# the worktree. With --bins DIR the binaries are those in DIR, e.g. an unpacked
# published tarball (mason-<version>-<target>.tar.gz of the release's Release run).
#
# Everything runs under the fixed directory /tmp/mason-fixture with its own HOME, so no
# path, user name or setting of the machine that runs this reaches the fixture.
set -eu

tag="${1:?usage: make-release-fixture.sh TAG [--bins DIR]}"
bins=""
if [ "${2:-}" = "--bins" ]; then
  bins="$(cd "${3:?--bins needs a directory}" && pwd)"
fi
repo_root="$(cd "$(dirname "$0")/../../../.." && pwd)"
out="$repo_root/crates/store/tests/fixtures/releases/$tag"
root=/tmp/mason-fixture
names="mason masond step-host mason-mcp fake-claude"

[ ! -e "$out" ] || { echo "$out exists; a published release's fixture is not remade" >&2; exit 1; }
[ ! -e "$root" ] || { echo "$root exists; remove it first" >&2; exit 1; }
sha="$(git -C "$repo_root" rev-parse "$tag^{commit}")"
mkdir -p "$root/bin" "$root/home" "$root/tmp" "$root/config/projects"

if [ -z "$bins" ]; then
  mkdir "$root/src"
  git -C "$repo_root" archive "$tag" | tar -x -C "$root/src"
  (cd "$root/src" && cargo build --release --bins)
  bins="$root/src/target/release"
fi
for n in $names; do
  cp "$bins/$n" "$root/bin/$n"
  codesign -f -s - "$root/bin/$n" 2>/dev/null || true
done

# A clean environment: the fixture's own HOME and user, nothing of the caller's.
clean=(env -i "HOME=$root/home" USER=owner LOGNAME=owner "TMPDIR=$root/tmp"
  PATH=/usr/bin:/bin:/usr/sbin:/sbin MASON_NO_MDNS=1
  "MASON_DATA_DIR=$root/data" "MASON_CONFIG_DIR=$root/config")
run() { "${clean[@]}" "$@"; }
mason() { run "$root/bin/mason" "$@"; }

printf '[user]\n\tname = Fixture Owner\n\temail = owner@example.invalid\n[init]\n\tdefaultBranch = main\n' \
  > "$root/home/.gitconfig"

# The project: a bare origin, the owner's checkout and its committed .mason/.
run git init -q --bare -b main "$root/origin.git"
run git clone -q "$root/origin.git" "$root/repo" 2>/dev/null
mkdir "$root/repo/.mason"
cat > "$root/repo/.mason/mason.toml" <<'EOF'
# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1
start = "explore"
explored_entry = "develop"

[resource.test-suite]
count = 1

[step.explore]
type = "agent"
category = "exploring"
agent = "light"
next = "develop"

[step.develop]
type = "agent"
category = "developing"
agent = "deep"
budget = "4h"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["unit"]
max_rounds = 1
on_red = "develop"
next = "land"

[step.land]
type = "landing"
category = "landing"
max_rounds = 3
on_red = "develop"

[suite.unit]
command = "sh run-tests.sh"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
uses = { test-suite = 1 }
EOF
cat > "$root/repo/.mason/landing.toml" <<'EOF'
# SPDX-License-Identifier: GPL-3.0-or-later
mode = "direct"
EOF
printf '# SPDX-License-Identifier: GPL-3.0-or-later\nif [ -e broken.txt ]; then echo "test greeting ... FAILED"; exit 1; fi\necho "test greeting ... ok"\n' \
  > "$root/repo/run-tests.sh"
printf 'A small project.\n' > "$root/repo/README"
run git -C "$root/repo" add -A
run git -C "$root/repo" commit -q -m init
run git -C "$root/repo" push -q origin main
run git -C "$root/repo" checkout -q -b owner-work

# The agent's script: every develop turn commits a file; the task whose title says
# "break" commits one that makes the suite red.
python3 -I - "$root/script.json" <<'EOF'
import json, sys
commit = ('case "$FAKE_PROMPT" in *"Break the greeting"*) echo x > broken.txt;; '
          '*) echo hello > hello.txt;; esac && git add -A && git commit -qm change')
plan = [{"call": {"tool": "submit_plan", "args": {
    "summary": "add a file", "files": ["hello.txt"], "approach": "write the file",
    "acceptance_criteria": ["the file exists"]}}}]
develop = [{"sh": commit}, {"call": {"tool": "submit_change",
    "args": {"summary": "added the file", "head": "$HEAD"}}}]
json.dump({"steps": {"explore": [plan] * 4, "develop": [develop] * 4}}, open(sys.argv[1], "w"))
EOF

# The configuration a user of the release keeps, with the settings it documents.
cat > "$root/config/projects/fixture.toml" <<EOF
# SPDX-License-Identifier: GPL-3.0-or-later
path = "$root/repo"
base = "main"
remote = "origin"
test = "sh run-tests.sh"
claude_bin = "$root/bin/fake-claude"
step_timeout_s = 120
test_timeout_s = 60
auto_retry = false
diagnose = false
max_test_rounds = 1

[agent_env]
FAKE_CLAUDE_SCRIPT = "$root/script.json"
EOF
cat > "$root/config/daemon.toml" <<'EOF'
# SPDX-License-Identifier: GPL-3.0-or-later
[daemon]
port = 0
retention_days = 30

[sessions]
idle_end_h = 12

[lan]
enabled = false

[llm]
policy = "fiscal-restraint"
move_after = "10m"

[recovery]
second_stage = false

[onboarding]
roots = []
EOF
cat > "$root/config/providers.toml" <<'EOF'
# SPDX-License-Identifier: GPL-3.0-or-later
[provider.claude]
label = "Claude"
adapter = "claude"
billing = "subscription"
sessions = 3
warn_at = 0.75
critical_at = 0.9
priority = 1
EOF
cat > "$root/config/update.toml" <<'EOF'
# SPDX-License-Identifier: GPL-3.0-or-later
channel = "release"
check_interval_s = 0
min_gap_s = 7200
takeover_wait_s = 3600

[backups]
keep = 5
EOF
cat > "$root/config/notify.toml" <<'EOF'
# SPDX-License-Identifier: GPL-3.0-or-later
[routing.decision]
monitor = "0s"

[quiet]
sound = "22:00-07:00"

[reminder]
after = "4h"
repeat = "24h"
attempts = 3

[speech]
daemon = false

[stall]
after = "30m"
long_wait = "2h"
EOF
cat > "$root/config/resources.toml" <<'EOF'
# SPDX-License-Identifier: GPL-3.0-or-later
[cpu]
compile_cpu_max = 70
compile_jobs = 2

[order]
max_wait_s = 900
EOF

daemon=""
cleanup() {
  [ -z "$daemon" ] || kill "$daemon" 2>/dev/null || true
  # Step hosts outlive their daemon; only those of this world.
  # Match the program's path only, never a shell that merely names the directory.
  ps -axo pid=,command= | awk -v r="$root/bin/" 'index($2, r) == 1 || index($2, "/private" r) == 1 {print $1}' |
    while read -r p; do kill "$p" 2>/dev/null || true; done
}
trap cleanup EXIT

"${clean[@]}" "$root/bin/masond" --data-dir "$root/data" --config-dir "$root/config" --port 0 \
  > "$root/masond.log" 2>&1 &
daemon=$!

state_of() { mason task show "$1" --json 2>/dev/null | python3 -I -c 'import json,sys; t=json.load(sys.stdin); print(t.get("state"), t.get("step"))'; }
wait_for() { # task, state
  i=0
  while [ "$i" -lt 180 ]; do
    case "$(state_of "$1" || true)" in "$2 "*) return 0 ;; esac
    i=$((i + 1))
    sleep 1
  done
  echo "task $1 did not become $2: $(state_of "$1")" >&2
  tail -40 "$root/masond.log" >&2
  exit 1
}
i=0
until mason task list >/dev/null 2>&1; do
  i=$((i + 1))
  [ "$i" -lt 60 ] || { cat "$root/masond.log" >&2; exit 1; }
  sleep 1
done

# `task add` prints "Filed task #N in fixture".
add() { mason task add "$@" --project fixture | sed -n 's/^Filed task #\([0-9]*\).*/\1/p'; }
first="$(add "Say hello" --body "Add hello.txt.")"
wait_for "$first" landed
second="$(add "Break the greeting" --body "Make the suite red.")"
# Filed while the second still runs: a release refuses `--after` a task that has failed.
add "Say goodbye" --body "Waits for the second task." --after "$second" >/dev/null
wait_for "$second" failed
sleep 3
mason task list
mason task list --json > "$root/tasks.json"

kill "$daemon"
wait "$daemon" 2>/dev/null || true
daemon=""

mkdir -p "$out/config/projects" "$out/project/.mason"
sqlite3 "$root/data/store.db" "PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE; VACUUM;" >/dev/null
cp "$root/data/store.db" "$out/store.db"
for f in daemon providers update notify resources; do cp "$root/config/$f.toml" "$out/config/"; done
cp "$root/config/projects/fixture.toml" "$out/config/projects/"
cp "$root/repo/.mason/mason.toml" "$root/repo/.mason/landing.toml" "$out/project/.mason/"
cp "$root/repo/run-tests.sh" "$out/project/"
python3 -I - "$root/tasks.json" "$out/MANIFEST.txt" "$tag" "$sha" <<'EOF'
import json, sys
tasks, out, tag, sha = sys.argv[1:]
rows = json.load(open(tasks))
rows = rows["tasks"] if isinstance(rows, dict) else rows
with open(out, "w") as f:
    f.write(f"# Made by crates/store/tests/fixtures/make-release-fixture.sh; one task per line: id, state, title.\n")
    f.write(f"tag {tag}\ncommit {sha}\nroot /tmp/mason-fixture\n")
    for t in sorted(rows, key=lambda t: t["id"]):
        f.write(f"task {t['id']} {t['state']} {t['title']}\n")
EOF
cat "$out/MANIFEST.txt"
echo "wrote $out"
