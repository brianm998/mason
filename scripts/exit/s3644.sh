#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 3644: the release's installed-binary proof (scripts/package/e2e-installed.sh) against a
# locally built tarball, with the fake agent. No network, no real LLM, no GitHub. A cargo test
# cannot do this: it packages release binaries and drives several of them as installed programs.
#  1. LAND and UPDATE pass on the unpacked tarball; the same build, with a fake agent that stops
#     working after the update, signed with a throwaway key (a stand-in minisign where there is
#     none), stands for the previous release, so this run's version is offered as its next patch.
#  2. A step host that cannot start fails the script, which prints the daemon log.
#  3. e2e-previous.sh: no published release leaves the folder empty; another API error fails.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
. scripts/lib/e2e.sh
e2e_root s3644 tool:minisign
fail() { echo "FAIL: $*" >&2; exit 1; }
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) target=aarch64-apple-darwin ;; Darwin-x86_64) target=x86_64-apple-darwin ;;
  Linux-aarch64|Linux-arm64) target=aarch64-unknown-linux-gnu ;; Linux-x86_64) target=x86_64-unknown-linux-gnu ;;
  *) fail "no target for this machine" ;;
esac

echo "== build the tarball"
bash scripts/package/tarball.sh "$target" --out "$E2E_ROOT/dist"
tarball=$(ls "$E2E_ROOT"/dist/mason-*-"$target".tar.gz)
mkdir -p "$E2E_ROOT/inst"
tar -xzf "$tarball" -C "$E2E_ROOT/inst"
inst=$(echo "$E2E_ROOT"/inst/mason-*)

# Without minisign a stand-in signs and accepts, as in s26, so the install, the release channel and
# the takeover still run; that a signature is really checked is s274 and update_release.rs.
if ! command -v minisign >/dev/null 2>&1; then
  echo "note: no minisign on this machine: a stand-in is used, signatures are not checked here"
  mkdir -p "$E2E_ROOT/shim"
  cat > "$E2E_ROOT/shim/minisign" <<'SHIM'
#!/bin/sh
mode=""; pub=""; sec=""; msg=""; out=""
while [ $# -gt 0 ]; do
  case "$1" in
    -G) mode=G ;; -S) mode=S ;; -V*) mode=V ;;
    -p) pub=$2; shift ;; -s) sec=$2; shift ;; -m) msg=$2; shift ;; -x) out=$2; shift ;; -P) shift ;;
  esac
  shift
done
case "$mode" in
  G) printf 'untrusted comment: stand-in\nRW%054d\n' 0 > "$pub"; echo stand-in > "$sec" ;;
  S) echo stand-in > "${out:-$msg.minisig}" ;;
  V) exit 0 ;;
  *) exit 2 ;;
esac
SHIM
  chmod +x "$E2E_ROOT/shim/minisign"
  PATH="$E2E_ROOT/shim:$PATH"; export PATH
fi
prev="$E2E_ROOT/previous"
mkdir -p "$prev" "$E2E_ROOT/key" "$E2E_ROOT/old"
# An older release's fake agent can stop working once the daemon is updated (0.1.0's sends no
# contract token): this one drops the token as soon as the update's runtime is current, so the
# second task lands only if the script moved the project to the new release's fake agent.
tar -xzf "$tarball" -C "$E2E_ROOT/old"
old=$(echo "$E2E_ROOT"/old/mason-*)
cat > "$old/fake-claude" <<OLD
#!/bin/sh
[ ! -e "\$(dirname "\$0")/../../d/runtimes/current" ] || unset MASON_CONTRACT_TOKEN
exec "$inst/fake-claude" "\$@"
OLD
chmod +x "$old/fake-claude"
tar -C "$E2E_ROOT/old" -czf "$prev/$(basename "$tarball")" "$(basename "$old")"
bash scripts/package/checksums.sh "$prev"
minisign -G -E -f -W -p "$E2E_ROOT/key/pub" -s "$E2E_ROOT/key/sec" >/dev/null 2>&1 \
  || minisign -G -f -W -p "$E2E_ROOT/key/pub" -s "$E2E_ROOT/key/sec" >/dev/null
minisign -S -s "$E2E_ROOT/key/sec" -m "$prev/SHA256SUMS" >/dev/null
key=$(sed -n 2p "$E2E_ROOT/key/pub")

echo "== 1. land, then update"
out="$E2E_ROOT/good.txt"
E2E_NEW_TARBALL="$tarball" E2E_PREVIOUS_DIR="$prev" E2E_PREVIOUS_PUBKEY="$key" \
  bash scripts/package/e2e-installed.sh "$inst" > "$out" 2>&1 || { cat "$out" >&2; fail "the installed tarball did not pass"; }
cat "$out"
grep -q '^e2e-installed: LAND passed' "$out" || fail "LAND did not pass"
grep -q '^e2e-installed: UPDATE passed' "$out" || fail "UPDATE did not pass"
echo "PASS: the installed tarball landed a task and updated through the release channel"

echo "== 2. a step host that cannot start"
cp -R "$inst" "$E2E_ROOT/broken"
chmod -x "$E2E_ROOT/broken/step-host"
out="$E2E_ROOT/bad.txt"
if E2E_LAND_WAIT_S=120 bash scripts/package/e2e-installed.sh "$E2E_ROOT/broken" > "$out" 2>&1; then
  cat "$out" >&2; fail "it passed with a step host that cannot start"
fi
grep -q '::group::masond.log' "$out" || { cat "$out" >&2; fail "the daemon log was not printed"; }
grep -q 'host .* never came up' "$out" || { cat "$out" >&2; fail "the step host failure is not in the output"; }
grep -q '::group::task #' "$out" || { cat "$out" >&2; fail "the task was not shown"; }
echo "PASS: a step host that cannot start fails the run, with the log and the task"

echo "== 3. the previous release lookup"
mkdir -p "$E2E_ROOT/gh"
printf '#!/bin/sh\necho "gh: Not Found (HTTP 404)" >&2\nexit 1\n' > "$E2E_ROOT/gh/gh"; chmod +x "$E2E_ROOT/gh/gh"
PATH="$E2E_ROOT/gh:$PATH" GITHUB_REPOSITORY=o/r bash scripts/package/e2e-previous.sh "$target" "$E2E_ROOT/none" \
  || fail "no published release must not fail"
[ -z "$(ls -A "$E2E_ROOT/none")" ] || fail "something was fetched with no release"
printf '#!/bin/sh\necho "gh: Server Error (HTTP 500)" >&2\nexit 1\n' > "$E2E_ROOT/gh/gh"
if PATH="$E2E_ROOT/gh:$PATH" GITHUB_REPOSITORY=o/r bash scripts/package/e2e-previous.sh "$target" "$E2E_ROOT/err" 2>/dev/null; then
  fail "an API error was taken for no release"
fi
echo "PASS: no release skips, an API error fails"
echo "s3644: all checks passed"
