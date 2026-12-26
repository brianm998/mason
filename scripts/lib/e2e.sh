# SPDX-License-Identifier: GPL-3.0-or-later
# Shared harness for the end-to-end exit scripts (decision 2898, stage s3145). Source it from the
# repository root after `set -euo pipefail`:
#   . scripts/lib/e2e.sh
#   e2e_root s1234          # E2E_ROOT: a temporary directory, removed on exit with every tracked pid
#   e2e_build --features mason-daemon/test-config --workspace --bins   # once per tree, not per script
#   e2e_repo "$E2E_ROOT"    # bare origin.git + clone repo (branch main); write files; e2e_base MSG
#   e2e_daemon DATA CONFIG PROJECT 'path = "..."' 'base = "main"'      # project TOML, masond, daemon.json
#   wait_for 30 CMD...      # poll CMD with a short backoff; on the deadline name CMD and return 1
# There is no fixed sleep here for a script to copy: wait for something it can observe.
. "$(dirname "${BASH_SOURCE[0]}")/bounded.sh"

E2E_PIDS=""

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
  log=${E2E_DAEMON_LOG:-$E2E_ROOT/masond.log}
  mkdir -p "$data" "$config/projects"
  [ "$#" -eq 0 ] || printf '%s\n' "$@" > "$config/projects/$project.toml"
  # shellcheck disable=SC2086
  "$bin/masond" --port 0 --data-dir "$data" --config-dir "$config" --heartbeat-ms 100 \
    --sweep-ms 3600000 --owner "${USER:-owner}" ${E2E_DAEMON_ARGS:-} 2>>"$log" &
  E2E_DAEMON_PID=$!
  e2e_track "$E2E_DAEMON_PID"
  _e2e_up() { kill -0 "$E2E_DAEMON_PID" 2>/dev/null || { cat "$log" >&2; exit 1; }; [ -s "$data/daemon.json" ]; }
  wait_for 60 _e2e_up
}
