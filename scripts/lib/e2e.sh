# SPDX-License-Identifier: GPL-3.0-or-later
# Shared harness for the end-to-end exit scripts (decision 2898, stage s3145). Source it from the
# repository root after `set -euo pipefail`:
#   . scripts/lib/e2e.sh
#   e2e_root s1234          # E2E_ROOT: a temporary directory, removed on exit with every tracked pid
#   e2e_build --features mason-daemon/test-config --workspace --bins   # once per tree, not per script
#   e2e_repo "$E2E_ROOT"    # bare origin.git + clone repo (branch main); write files; e2e_base MSG
#   e2e_daemon DATA CONFIG PROJECT 'path = "..."' 'base = "main"'      # project TOML, masond, daemon.json
#   wait_for 30 CMD...      # poll CMD with a short backoff; on the deadline name CMD and return 1
#   daemon_wait PID LOG CMD...   # wait until a test daemon answers CMD, with a give-up limit
# Sourcing it drops an inherited MASON_RUN_TOKEN, so source it before the first call to a test
# daemon (stage s901867; scripts/check-exit-guards.sh checks it).
# There is no fixed sleep here for a script to copy: wait for something it can observe.
. "$(dirname "${BASH_SOURCE[0]}")/bounded.sh"

# An agent's run token is for the real daemon. A test daemon answers it 401, so the CLI must use the
# test daemon's owner secret instead. A script that means to send a token sets it on that command.
unset MASON_RUN_TOKEN

E2E_PIDS=""

# e2e_env ROOT [HOST_VARIABLE | tool:PROGRAM ...] for scripts with their own cleanup trap.
# Keep the runner's build shim and test controls, plus the named build inputs
# shared with Scratch. Unexport the rest so shell settings stay local.
# A script that removes ROOT itself and then runs `cargo test` gets the caller's environment back
# for it (stage s4528): HOME, TMPDIR and PATH would otherwise name removed folders.
_e2e_env_dir=
_e2e_inputs=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/test-env.txt
_e2e_swift_lock=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/target/.e2e-swift.lock
e2e_env() {
  local dir=$1/.env name reason tool src keep extra=
  shift
  case "$dir" in /tmp/*) ;; *) echo "e2e_env: expected a root under /tmp" >&2; return 1 ;; esac
  [ "${#dir}" -le 65 ] || { echo "e2e_env: long socket root $dir" >&2; return 1; }
  mkdir -p "$dir/home" "$dir/codex" "$dir/tmp" "$dir/tools" "$dir/stubs"
  if [ -z "$_e2e_env_dir" ]; then
    _e2e_env_save
    # The first compile starts sccache's server, which outlives this script and serves the whole
    # machine. Started in here it would keep a TMPDIR that is about to be removed, and every cached
    # compile after that fails. So it is started now; one that runs already is left alone.
    ! type -P sccache >/dev/null || sccache --start-server >/dev/null 2>&1 </dev/null || true
  fi
  _e2e_env_dir=$dir
  cargo() {
    [ -d "$_e2e_env_dir" ] || _e2e_env_leave
    command cargo "$@"
  }
  # Two SwiftPM builds in one build directory do not wait for each other as cargo's do: one ends
  # with "database is locked" or "fatalError". Scripts run side by side, so they take turns here.
  if [ -x /usr/bin/lockf ] && type -P swift >/dev/null; then
    swift() {
      mkdir -p "${_e2e_swift_lock%/*}"
      /usr/bin/lockf -k "$_e2e_swift_lock" swift "$@"
    }
  fi
  export CARGO_HOME=${CARGO_HOME:-$HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
  export GRADLE_USER_HOME=${GRADLE_USER_HOME:-$HOME/.gradle}
  for name in "$@"; do
    case "$name" in tool:*) extra="$extra ${name#tool:}" ;; esac
  done
  keep=" $* MASON_TEST_CONFIG MASON_REAL_CARGO MASON_CARGO_SHIM_LOG MASON_CARGO_SHIM_COUNT "
  keep="$keep MASON_SKIP_SWIFT MASON_SKIP_COMPOSE MASON_TEST_HELPERS_BUILT MASON_PREBUILT_BINS "
  while read -r name reason; do
    case "$name" in ''|'#'*) continue ;; esac
    keep="$keep$name "
  done < "$_e2e_inputs"
  for name in $(compgen -e); do
    case "$keep" in *" $name "*) ;; *) export -n "$name"; _e2e_unexported="$_e2e_unexported $name" ;; esac
  done
  # Symlink named programs only. The cargo shim and a developer's agents
  # can live alongside unrelated programs in the same PATH directory.
  # python3 by name: /usr/bin's is Xcode's shim, an older Python without tomllib (s238).
  for tool in cargo rustup rustc rustdoc rustfmt cargo-fmt clippy-driver cargo-clippy python3 swift java gradle $extra; do
    src=$(type -P "$tool") || continue
    case "$src" in /*) ln -s "$src" "$dir/tools/$tool" ;; esac
  done
  export HOME="$dir/home" CODEX_HOME="$dir/codex" TMPDIR="$dir/tmp"
  export PATH="$dir/stubs:$dir/tools:/usr/bin:/bin:/usr/sbin:/sbin"
}

_e2e_env_save() {
  _e2e_unexported=
  _e2e_path=$PATH _e2e_home=$HOME
  _e2e_codex=${CODEX_HOME-} _e2e_codex_set=${CODEX_HOME+set}
  _e2e_tmp=${TMPDIR-} _e2e_tmp_set=${TMPDIR+set}
}

# Undo e2e_env in this shell.
_e2e_env_leave() {
  local name
  export PATH="$_e2e_path" HOME="$_e2e_home"
  if [ -n "$_e2e_codex_set" ]; then export CODEX_HOME="$_e2e_codex"; else unset CODEX_HOME; fi
  if [ -n "$_e2e_tmp_set" ]; then export TMPDIR="$_e2e_tmp"; else unset TMPDIR; fi
  for name in $_e2e_unexported; do export "$name"; done
  _e2e_env_dir=
  unset -f cargo
}

# Read the port after daemon_wait, without racing another listener for a free port.
e2e_port() {
  python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["port"])' "$1/daemon.json"
}


# wait_for DEADLINE_S CMD...: run CMD until it succeeds; return 1 naming CMD when the deadline passes.
wait_for() {
  local secs=$1 end i=0 d; shift
  end=$((SECONDS + secs))
  until "$@" >/dev/null; do
    if [ "$SECONDS" -ge "$end" ]; then
      echo "wait_for: gave up after ${secs}s waiting for: $*" >&2
      return 1
    fi
    case $i in 0) d=0.05 ;; 1) d=0.1 ;; 2) d=0.2 ;; *) d=0.4 ;; esac
    i=$((i + 1))
    sleep "$d"
  done
}

# daemon_wait PID LOG CMD...: run CMD (`m status`, `test -s .../daemon.json`) until it succeeds.
# Returns 1 when process PID is gone, or after E2E_DAEMON_WAIT_S seconds (180: a give-up limit, not
# an expectation), printing CMD's last error and the tail of LOG.
daemon_wait() {
  local pid=$1 log=$2 end err why limit=${E2E_DAEMON_WAIT_S:-180}; shift 2
  end=$((SECONDS + limit))
  until err=$("$@" 2>&1 >/dev/null); do
    why=
    kill -0 "$pid" 2>/dev/null || why="process $pid exited"
    [ -n "$why" ] || [ "$SECONDS" -lt "$end" ] || why="gave up after ${limit}s"
    if [ -n "$why" ]; then
      echo "daemon_wait: $why while waiting for: $*" >&2
      echo "daemon_wait: last error: ${err:-none}" >&2
      echo "daemon_wait: tail of $log:" >&2
      tail -n 200 "$log" >&2 || true
      return 1
    fi
    sleep 0.1
  done
}

# e2e_track PID...: kill these pids (kill -9) when the script exits.
e2e_track() { E2E_PIDS="$E2E_PIDS $*"; }

e2e_cleanup() {
  local p
  for p in $E2E_PIDS; do kill -9 "$p" 2>/dev/null || true; done
  # A script that needs more (reaping step hosts) defines e2e_on_exit.
  if [ "$(type -t e2e_on_exit)" = function ]; then e2e_on_exit || true; fi
  [ -z "${E2E_ROOT:-}" ] || rm -rf "$E2E_ROOT"
}

# e2e_root NAME: set E2E_ROOT to a new temporary directory and clean up on exit.
# Under /tmp, not $TMPDIR: daemons put unix sockets below it (a node's is root +
# /nd/node/hosts/<16 hex>/sock), which must stay within 100 characters, and macOS's TMPDIR alone is
# about 50 (stage s3967). A root over 60 characters is removed and refused.
e2e_root() {
  E2E_ROOT=$(mktemp -d "/tmp/mason-${1:-e2e}.XXXXXX")
  if [ "${#E2E_ROOT}" -gt 60 ]; then
    echo "e2e_root: $E2E_ROOT is too long for a unix socket path" >&2
    rm -rf "$E2E_ROOT"
    return 1
  fi
  trap e2e_cleanup EXIT
  e2e_env "$E2E_ROOT" "${@:2}"
}

# e2e_build CARGO_BUILD_ARGS...: `cargo build -q ARGS` once per tree and argument list. A stamp under
# target/ (one per argument list) holds the key (tree of HEAD, the diff against it, untracked file
# contents, the arguments) and is current only while no binary in target/debug is newer than it, so
# another cargo build or a cargo test that replaced the binaries forces a rebuild. A lock directory
# keeps two scripts from building at once. Default arguments: --workspace --bins.
e2e_build() {
  [ "$#" -gt 0 ] || set -- --workspace --bins
  local top key stamp lock
  top=$(git rev-parse --show-toplevel) || return 1
  key=$({ git -C "$top" rev-parse 'HEAD^{tree}'; git -C "$top" diff HEAD; \
          git -C "$top" ls-files -o --exclude-standard -z | (cd "$top" && xargs -0 cat 2>/dev/null); \
          printf '%s\n' "$@"; } | cksum)
  stamp="$top/target/.e2e-build.$(printf '%s\n' "$@" | cksum | tr -d ' ').stamp"
  lock="$top/target/.e2e-build.lock"
  mkdir -p "$top/target"
  # Current: the key matches and no binary was written after the stamp (another cargo build, with
  # other features, or a cargo test, replaced it).
  _e2e_stamp_current() {
    [ "$(cat "$stamp" 2>/dev/null)" = "$key" ] || return 1
    [ -x "$top/target/debug/masond" ] || return 1
    [ -z "$(find "$top/target/debug" -maxdepth 1 -type f -perm -u+x -newer "$stamp" 2>/dev/null | head -1)" ]
  }
  _e2e_take_lock() {
    if mkdir "$lock" 2>/dev/null; then echo $$ > "$lock/pid"; return 0; fi
    # A lock whose owner is gone is stale.
    local o; o=$(cat "$lock/pid" 2>/dev/null || true)
    if [ -n "$o" ] && ! kill -0 "$o" 2>/dev/null; then rm -rf "$lock"; fi
    if mkdir "$lock" 2>/dev/null; then echo $$ > "$lock/pid"; return 0; fi
    return 1
  }
  _e2e_lock_or_current() { _e2e_stamp_current || _e2e_take_lock; }
  wait_for "${E2E_BUILD_WAIT_S:-1800}" _e2e_lock_or_current || return 1
  if _e2e_stamp_current; then
    [ ! -d "$lock" ] || [ "$(cat "$lock/pid" 2>/dev/null)" != $$ ] || rm -rf "$lock"
    return 0
  fi
  if (cd "$top" && cargo build -q "$@"); then
    printf '%s\n' "$key" > "$stamp"
    rm -rf "$lock"
  else
    rm -rf "$lock"
    return 1
  fi
}

# e2e_repo DIR: a bare origin DIR/origin.git and a clone DIR/repo on branch main, with a committer.
e2e_repo() {
  git init -q --bare -b main "$1/origin.git"
  git clone -q "$1/origin.git" "$1/repo" 2>/dev/null
  git -C "$1/repo" checkout -q -b main
  git -C "$1/repo" config user.name t
  git -C "$1/repo" config user.email t@t
}

# e2e_base DIR [MESSAGE]: commit everything in DIR/repo as the base and push it to origin/main.
e2e_base() {
  git -C "$1/repo" add -A
  git -C "$1/repo" commit -qm "${2:-base}"
  git -C "$1/repo" push -q origin main
  git -C "$1/repo" fetch -q origin
}

# e2e_daemon DATA CONFIG PROJECT [TOML_LINE...]: write CONFIG/projects/PROJECT.toml from the lines
# (none: leave the file alone), start masond with --data-dir DATA --config-dir CONFIG, track it, and
# wait for DATA/daemon.json. Sets E2E_DAEMON_PID. Log: ${E2E_DAEMON_LOG:-$E2E_ROOT/masond.log}.
# Binaries: ${E2E_BIN:-target/debug}. Extra masond flags: E2E_DAEMON_ARGS.
e2e_daemon() {
  local data=$1 config=$2 project=$3 bin=${E2E_BIN:-target/debug} log
  shift 3
  case " ${E2E_DAEMON_ARGS:-} " in
    *" --port "*|*" --port="*) echo "e2e_daemon: --port is always 0" >&2; return 1 ;;
  esac
  log=${E2E_DAEMON_LOG:-$E2E_ROOT/masond.log}
  mkdir -p "$data" "$config/projects"
  [ "$#" -eq 0 ] || printf '%s\n' "$@" > "$config/projects/$project.toml"
  # shellcheck disable=SC2086
  "$bin/masond" --port 0 --data-dir "$data" --config-dir "$config" --heartbeat-ms 100 \
    --sweep-ms 3600000 --owner "${USER:-owner}" ${E2E_DAEMON_ARGS:-} 2>>"$log" &
  E2E_DAEMON_PID=$!
  e2e_track "$E2E_DAEMON_PID"
  daemon_wait "$E2E_DAEMON_PID" "$log" test -s "$data/daemon.json"
}

# --- A fake-agent project taken from `mason init` to a landed task (s26, scripts/package/e2e-installed.sh).
# e2e_wait_landed and e2e_prove_landed call `m`, which the caller defines: the `mason` CLI, run in
# the project's repository with its data and config directories.

# e2e_reap_hosts DATA: kill the step hosts, and their commands, recorded under DATA.
e2e_reap_hosts() {
  local f hp cp
  for f in "$1"/h/*/host.kv; do
    [ -e "$f" ] || continue
    hp=$(sed -n "s/^host_pid=//p" "$f"); cp=$(sed -n "s/^child_pid=//p" "$f")
    if [ -n "$hp" ] && ps -o command= -p "$hp" 2>/dev/null | grep -qF "step-host --dir $(dirname "$f")"; then
      kill -9 "-$cp" 2>/dev/null || true; kill -9 "$hp" 2>/dev/null || true
    fi
  done
}

# e2e_sample_python DIR: a repository with one passing test.
e2e_sample_python() {
  mkdir -p "$1"
  printf 'def add(a, b):\n    return a + b\n' > "$1/calc.py"
  printf 'import unittest\nimport calc\n\nclass CalcTests(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(calc.add(1, 2), 3)\n\nif __name__ == "__main__":\n    unittest.main()\n' > "$1/test_calc.py"
  printf '' > "$1/requirements.txt"; printf '__pycache__/\n' > "$1/.gitignore"
}

# e2e_fake_agent DIR: DIR/script.json for fake-claude: each developer turn adds a line to
# MASON-WORKS.md and submits; each review approves.
e2e_fake_agent() {
  local turn rev
  cat > "$1/agent.sh" <<SH
printf 'MASON landed this task.\n' >> MASON-WORKS.md
git add -A; git -c user.name=t -c user.email=t@t commit -qm "prove MASON works"
SH
  turn='[{"sh": "sh '"$1"'/agent.sh"}, {"call": {"tool": "submit_change", "args": {"summary": "added the file", "head": "$HEAD"}}}]'
  rev='[{"call": {"tool": "submit_review", "args": {"verdict": "approve", "summary": "fine"}}}]'
  echo '{"steps": {"develop": ['"$turn,$turn,$turn"'], "review": ['"$rev,$rev,$rev"']}}' > "$1/script.json"
}

# e2e_merge_setup REPO PROJECT_TOML SCRIPT_JSON: the owner merges mason/setup, pushes it and goes
# back to their own work; the project's agent gets the fake's script.
e2e_merge_setup() {
  git -C "$1" merge -q --ff-only mason/setup
  git -C "$1" push -q origin main
  git -C "$1" checkout -q -b owner-work
  printf '\n[agent_env]\nFAKE_CLAUDE_SCRIPT = "%s"\n' "$3" >> "$2"
}

# e2e_task_state ID: the task's state, empty when it cannot be read.
e2e_task_state() { m task show "$1" --json 2>/dev/null | sed -n 's/^  "state": "\(.*\)",$/\1/p'; }

# e2e_prove_landed PROJECT DEADLINE_S [HOOK]: file the proof task and wait until it reads landed.
# HOOK ID runs on each poll. Sets E2E_TASK and E2E_STATE; returns 1, with the task shown, when the
# task fails or the deadline (a hang guard, not a measure of speed) passes.
e2e_prove_landed() {
  local out hook=${3:-}
  out=$(m init --prove-only --id "$1" 2>&1) || { echo "$out" >&2; echo "the proof task was not filed" >&2; return 1; }
  E2E_TASK=$(echo "$out" | sed -n 's/.*Filed task #\([0-9]*\).*/\1/p')
  [ -n "$E2E_TASK" ] || { echo "no task id in: $out" >&2; return 1; }
  E2E_STATE=""
  _e2e_settled() {
    E2E_STATE=$(e2e_task_state "$E2E_TASK")
    [ -z "$hook" ] || [ "$E2E_STATE" = landed ] || "$hook" "$E2E_TASK" || E2E_STATE=hook-failed
    case "$E2E_STATE" in landed|failed|hook-failed) return 0 ;; *) return 1 ;; esac
  }
  if ! wait_for "$2" _e2e_settled || [ "$E2E_STATE" != landed ]; then
    echo "task #$E2E_TASK did not land; it is ${E2E_STATE:-unreadable}" >&2
    m task show "$E2E_TASK" >&2 || true
    return 1
  fi
}
