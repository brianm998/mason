#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Release end-to-end proof (task 3698), run against INSTALLED binaries with the fake agent. No real
# LLM and no secrets.
#
#   e2e-installed.sh BINDIR
#
# LAND: a scratch repository with one passing test and a local bare origin, `mason init`, merge and
# push the setup branch, `masond` (not --demo), `mason doctor` with no FAIL, then the proof task
# must read landed. BINDIR holds the installed mason, masond, step-host, mason-mcp and fake-claude.
#
# UPDATE (when E2E_PREVIOUS_DIR holds the previous release): install it with install.sh into its
# own prefix, start its daemon, land a task, offer E2E_NEW_TARBALL through the release channel
# (file://, signed with a throwaway key), run `mason update`, and check that the new version runs,
# the earlier task is still landed and another one lands (with the new release's fake agent).
#
# Environment:
#   E2E_PREVIOUS_DIR     the previous release's tarball(s), SHA256SUMS and SHA256SUMS.minisig;
#                        unset or empty: there is no earlier release, the update phase is skipped
#   E2E_PREVIOUS_PUBKEY  the key that signed them, when it is not the one pinned in install.sh
#   E2E_NEW_TARBALL      this run's tarball for this platform (needed for the update phase)
#   E2E_LAND_WAIT_S, E2E_UPDATE_WAIT_S   hang guards (600, 900)
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
[ $# -eq 1 ] || { echo "usage: e2e-installed.sh BINDIR" >&2; exit 2; }
bin=$(cd "$1" && pwd)
new_tar=${E2E_NEW_TARBALL:-}
[ -z "$new_tar" ] || new_tar=$(cd "$(dirname "$new_tar")" && pwd)/$(basename "$new_tar")
prev_dir=${E2E_PREVIOUS_DIR:-}
[ -z "$prev_dir" ] || [ ! -d "$prev_dir" ] || prev_dir=$(cd "$prev_dir" && pwd)
cd "$here"
. scripts/lib/e2e.sh
unset MASON_DATA_DIR
# Step host socket paths are short only under /tmp.
e2e_root e2e-installed tool:minisign
land_wait=${E2E_LAND_WAIT_S:-600}
update_wait=${E2E_UPDATE_WAIT_S:-900}
W=""; CLI=""; tasks=""

fail() { echo "FAIL: $*" >&2; exit 1; }
m() { (cd "$W/repo" && "$CLI" --data-dir "$W/d" --config-dir "$W/c" "$@"); }

daemon_pid() { sed -n 's/.*"pid": *\([0-9]*\).*/\1/p' "$1/daemon.json" 2>/dev/null | head -n 1; }
on_exit() {
  local st=$? w p t
  if [ "$st" -ne 0 ]; then
    for w in "$E2E_ROOT"/land "$E2E_ROOT"/update; do
      [ -d "$w" ] || continue
      W=$w
      echo "::group::masond.log ($(basename "$w"))" >&2
      cat "$w/masond.log" >&2 2>/dev/null || echo "(no log)" >&2
      echo "::endgroup::" >&2
      for t in $tasks; do
        [ "${t%%:*}" = "$(basename "$w")" ] || continue
        echo "::group::task #${t##*:} ($(basename "$w"))" >&2
        m task show "${t##*:}" >&2 || true
        echo "::endgroup::" >&2
      done
    done
  fi
  # A takeover may have replaced the daemon: kill what daemon.json names too.
  for w in "$E2E_ROOT"/land "$E2E_ROOT"/update; do
    p=$(daemon_pid "$w/d") || true
    [ -z "$p" ] || e2e_track "$p"
  done
  e2e_cleanup
}
e2e_on_exit() {
  local w
  for w in "$E2E_ROOT"/land "$E2E_ROOT"/update; do e2e_reap_hosts "$w/d"; done
}
trap on_exit EXIT

# world NAME BINDIR: a scratch repository set up by `mason init` with the fake agent.
world() {
  W="$E2E_ROOT/$1"; CLI="$2/mason"
  mkdir -p "$W"
  e2e_repo "$W"
  e2e_sample_python "$W/repo"
  e2e_base "$W" init
  e2e_fake_agent "$W"
  m init --workflow solo-fast --yes --no-prove --landing direct --agent-bin "$2/fake-claude" --id sample \
    || fail "mason init failed"
  e2e_merge_setup "$W/repo" "$W/c/projects/sample.toml" "$W/script.json"
}

daemon_up() { kill -0 "$E2E_DAEMON_PID" 2>/dev/null || fail "masond exited before it answered"; m status 2>/dev/null; }
# start_daemon BINDIR [MASOND_ARG...]
start_daemon() {
  local b=$1; shift
  "$b/masond" --port 0 --data-dir "$W/d" --config-dir "$W/c" --heartbeat-ms 100 "$@" >>"$W/masond.log" 2>&1 &
  E2E_DAEMON_PID=$!
  e2e_track "$E2E_DAEMON_PID"
  wait_for 120 daemon_up || fail "masond did not start"
}

doctor_clean() {
  local out
  out=$(m doctor 2>&1) || true
  echo "$out"
  if grep -q '^FAIL' <<< "$out"; then fail "mason doctor reports failures"; fi
}

land() {  # LABEL
  local ok=0
  e2e_prove_landed sample "$land_wait" || ok=1
  [ -z "${E2E_TASK:-}" ] || tasks="$tasks $(basename "$W"):$E2E_TASK"
  [ "$ok" = 0 ] || fail "the proof task did not land ($1)"
  git -C "$W/origin.git" show main:MASON-WORKS.md | grep -qx 'MASON landed this task.' \
    || fail "the landed change is not on origin/main ($1)"
  echo "e2e-installed: task #$E2E_TASK landed ($1)"
}

echo "== LAND: the installed binaries in $bin"
for f in mason masond step-host mason-mcp fake-claude; do [ -e "$bin/$f" ] || fail "$bin/$f is missing"; done
"$bin/mason" --version
"$bin/masond" --version
world land "$bin"
# git before 2.48 (Apple's, on the release runners) records no origin/HEAD, so `--prove-only` from
# owner-work must take the base from the registration. Newer git records it on fetch: stop that here.
git -C "$W/repo" config remote.origin.followRemoteHEAD never
git -C "$W/repo" remote set-head origin --delete 2>/dev/null || true   # an old git may have none to delete
! git -C "$W/repo" symbolic-ref -q refs/remotes/origin/HEAD >/dev/null || fail "origin/HEAD is still recorded"
start_daemon "$bin"
doctor_clean
land "installed"
echo "e2e-installed: LAND passed"

if [ -z "$prev_dir" ] || [ -z "$(ls -A "$prev_dir" 2>/dev/null)" ]; then
  echo "e2e-installed: no earlier release: the update phase is skipped"
  exit 0
fi

echo "== UPDATE: from the previous release"
[ -n "$new_tar" ] && [ -f "$new_tar" ] || fail "E2E_NEW_TARBALL is not a file: ${new_tar:-unset}"
command -v minisign >/dev/null 2>&1 || fail "the update phase needs minisign"
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) target=aarch64-apple-darwin ;; Darwin-x86_64) target=x86_64-apple-darwin ;;
  Linux-aarch64|Linux-arm64) target=aarch64-unknown-linux-gnu ;; Linux-x86_64) target=x86_64-unknown-linux-gnu ;;
  *) fail "no target for this machine" ;;
esac
prev_tar=$(ls "$prev_dir"/mason-*-"$target".tar.gz 2>/dev/null | head -n 1) || true
[ -n "$prev_tar" ] || fail "$prev_dir has no mason-<version>-$target.tar.gz"
pv=$(basename "$prev_tar"); pv=${pv#mason-}; pv=${pv%-$target.tar.gz}
nv=$(basename "$new_tar"); nv=${nv#mason-}; nv=${nv%-$target.tar.gz}
# The channel only moves forward. A run that is not newer than the last release (a dry run, or a
# rebuild of the same version) offers its packages under the previous version's next patch.
label=$(python3 -I -c '
import sys
key = lambda v: [int(x) for x in v.split("-")[0].split(".")]
p, n = sys.argv[1], sys.argv[2]
a, b, c = key(p)
print(n if key(n) > key(p) else f"{a}.{b}.{c + 1}")' "$pv" "$nv")
[ "$label" = "$nv" ] || echo "e2e-installed: this run is $nv, not newer than $pv: offering it as $label"

up="$E2E_ROOT/update"
mkdir -p "$up/key" "$up/rel/assets" "$up/rel/api/releases" "$up/unpack"
MASON_MINISIGN_PUBKEY="${E2E_PREVIOUS_PUBKEY:-}" bash scripts/install.sh --version "$pv" \
  --prefix "$up/prefix" --base-url "file://$prev_dir" --no-profile || fail "install.sh could not install $pv"
# install.sh leaves out the fake agent and the askpass helper.
tar -xzf "$prev_tar" -C "$up/unpack"
cp "$up/unpack"/*/fake-claude "$up/unpack"/*/mason-askpass.sh "$up/prefix/bin/"

# The new release: this run's tarball, its checksums, a throwaway signature and the API answer.
asset="mason-$label-$target.tar.gz"
if [ "$label" = "$nv" ]; then
  cp "$new_tar" "$up/rel/assets/$asset"
else
  mkdir -p "$up/repack"
  tar -xzf "$new_tar" -C "$up/repack"
  mv "$up/repack/mason-$nv-$target" "$up/repack/mason-$label-$target"
  tar -C "$up/repack" -czf "$up/rel/assets/$asset" "mason-$label-$target"
fi
bash scripts/package/checksums.sh "$up/rel/assets"
# minisign 2 needs -E for an Ed25519 key; 0.11 has no -E and needs none.
minisign -G -E -f -W -p "$up/key/pub" -s "$up/key/sec" >/dev/null 2>&1 \
  || minisign -G -f -W -p "$up/key/pub" -s "$up/key/sec" >/dev/null
minisign -S -s "$up/key/sec" -m "$up/rel/assets/SHA256SUMS" >/dev/null
url="file://$up/rel/assets"
printf '{"tag_name":"v%s","assets":[{"name":"%s","browser_download_url":"%s/%s"},{"name":"SHA256SUMS","browser_download_url":"%s/SHA256SUMS"},{"name":"SHA256SUMS.minisig","browser_download_url":"%s/SHA256SUMS.minisig"}]}\n' \
  "$label" "$asset" "$url" "$asset" "$url" "$url" > "$up/rel/api/releases/latest"

world update "$up/prefix/bin"
# 0.1.4 and earlier read the base from the checked-out branch unless origin/HEAD names it: record it
# for the previous release, as a newer git would. LAND above checks this build without it.
git -C "$W/repo" remote set-head origin main
printf 'channel = "release"\nrelease_api = "file://%s/rel/api"\ncheck_interval_s = 0\n' "$up" > "$W/c/update.toml"
export MASON_MINISIGN_PUBKEY
MASON_MINISIGN_PUBKEY=$(sed -n 2p "$up/key/pub")
start_daemon "$up/prefix/bin" --managed
land "previous release $pv"
first=$E2E_TASK

m update || fail "mason update failed"
running_new() {
  m update status --json 2>/dev/null \
    | python3 -I -c 'import json,sys; sys.exit(0 if json.load(sys.stdin).get("running") == sys.argv[1] else 1)' "$label"
}
wait_for "$update_wait" running_new || { m update status >&2 || true; fail "the daemon never ran $label"; }
new_bin="$W/d/runtimes/$label"
[ "$(cat "$W/d/runtimes/current")" = "$label" ] || fail "runtimes/current is not $label"
"$new_bin/masond" --version | grep -qF "$nv" || fail "the running runtime is not this run's build ($nv)"
CLI="$new_bin/mason"
[ "$(e2e_task_state "$first")" = landed ] || fail "task #$first is no longer landed after the update"
# The project still names the previous release's fake agent, which need not work with the new daemon
# (0.1.0's sends no contract token): point it at the new runtime's.
toml="$W/c/projects/sample.toml"
grep -q '^claude_bin = ' "$toml" || fail "$toml names no claude_bin"
sed "s|^claude_bin = .*|claude_bin = \"$new_bin/fake-claude\"|" "$toml" > "$toml.new"
mv "$toml.new" "$toml"
m project reload --project sample || fail "mason project reload failed"
land "updated to $label"
echo "e2e-installed: UPDATE passed: $pv to $label; task #$first kept, task #$E2E_TASK landed"
