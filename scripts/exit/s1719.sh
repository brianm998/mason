#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1719 exit test (decision 1709): a develop check runs only the task's own exit scripts.
#  1. Over a real repository and a hand-made map, a change that edits a Rust function and one exit
#     script: the test step's selection (`masond exitcov-select`) is the wider set (the script that
#     ran the function and the edited script); the check's (`masond exitcov-select --check`) is the
#     edited script alone.
#  2. A `Cargo.lock` in the diff widens the test step to every script and the check not at all.
#  3. A change with no exit script of its own: the check runs none and says the test step does.
#  4. The rules also hold as the daemon's unit tests, and the daemon's check path puts the list on
#     the suite (integration test: the check's run is told its scripts, the test step's is not).
# Outcomes only, no timing assertions.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
cargo build -q --features mason-daemon/test-config -p mason-daemon --bin masond
masond=$PWD/target/debug/masond
tmp=$(mktemp -d /tmp/mason-s1719.XXXXXX)
e2e_env "$tmp"
trap 'rm -rf "$tmp" "$tmp.map.kv"' EXIT
fail() { echo "s1719 FAIL: $*" >&2; exit 1; }
cd "$tmp"
g() { git -c user.name=t -c user.email=t@t -c commit.gpgsign=false "$@"; }
g init -q -b main .
mkdir -p scripts/exit crates/x/src
printf 'fn foo() {\n    1;\n}\n\nfn bar() {\n    2;\n}\n' > crates/x/src/a.rs
for i in 1 2 3; do printf '#!/usr/bin/env bash\n# header\necho %s\n' "$i" > "scripts/exit/s$i.sh"; done
printf 'lock a\n' > Cargo.lock
g add -A; g commit -qm base
base=$(g rev-parse HEAD)
# The map, in the unit-tested format: s1 ran foo, s2 ran bar, s3 ran neither.
fnv() { python3 -I -c '
import sys
h = 0xcbf29ce484222325
for b in sys.stdin.read().rstrip().encode():
    h = ((h ^ b) * 0x100000001b3) & 0xffffffffffffffff
print(h)'; }
scripthash() { grep -v '^# ' "scripts/exit/s$1.sh" | grep -v '^$' | sed 's/[[:space:]]*$//' | fnv; }
{
  echo "commit=$base"; echo "made_at=$(date +%s)"; echo "traced=1"
  echo "script scripts/exit/s1.sh $(scripthash 1)"
  echo "fns scripts/exit/s1.sh crates/x/src/a.rs::foo"
  echo "files scripts/exit/s1.sh crates/x/src/a.rs"
  echo "script scripts/exit/s2.sh $(scripthash 2)"
  echo "fns scripts/exit/s2.sh crates/x/src/a.rs::bar"
  echo "files scripts/exit/s2.sh crates/x/src/a.rs"
  echo "script scripts/exit/s3.sh $(scripthash 3)"
} > "$tmp.map.kv"
step() { "$masond" exitcov-select --map "$tmp.map.kv" "$base" HEAD | grep -E '^scripts/' | tr '\n' ' ' | sed 's/ $//'; }
chk() { "$masond" exitcov-select --check --map "$tmp.map.kv" "$base" HEAD | grep -E '^scripts/' | tr '\n' ' ' | sed 's/ $//'; }

echo "== a Rust edit and one edited script: the test step takes the wider set, the check the script"
sed -i.bak 's/^    1;/    9;/' crates/x/src/a.rs; rm -f crates/x/src/a.rs.bak
printf '#!/usr/bin/env bash\necho changed\n' > scripts/exit/s2.sh
g commit -qam change
[ "$(step)" = "scripts/exit/s2.sh scripts/exit/s1.sh" ] || fail "test step selected: $(step)"
[ "$(chk)" = "scripts/exit/s2.sh" ] || fail "check selected: $(chk)"
"$masond" exitcov-select --check --map "$tmp.map.kv" "$base" HEAD | head -1 | grep -qF 'exit-scripts: 1 script(s): your own (s2). The test step runs the same; the scripts your change may affect run in the landing batch.' \
  || fail "check words: $("$masond" exitcov-select --check --map "$tmp.map.kv" "$base" HEAD | head -1)"

echo "== Cargo.lock widens the test step, not the check"
g reset -q --hard "$base"
printf 'lock b\n' > Cargo.lock
g commit -qam lock
"$masond" exitcov-select --map "$tmp.map.kv" "$base" HEAD | grep -qx 'all' || fail "test step is not all for Cargo.lock"
[ -z "$(chk)" ] || fail "check selected for Cargo.lock: $(chk)"

echo "== no exit script of its own: the check runs none and says so"
"$masond" exitcov-select --check --map "$tmp.map.kv" "$base" HEAD | head -1 | grep -qF 'exit-scripts: not run here, your change adds or edits no exit script; the test step runs none either, and the landing batch runs the ones it may affect.' \
  || fail "no-script words: $("$masond" exitcov-select --check --map "$tmp.map.kv" "$base" HEAD | head -1)"

cd - >/dev/null
if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
# A check tells this run which scripts to run; the tests' own daemons must not inherit that list.
unset MASON_EXIT_ONLY
for t in \
  a_check_runs_only_the_scripts_its_change_adds_or_edits \
  a_check_adds_the_scripts_that_were_red_for_the_task \
  cargo_lock_in_the_diff_widens_the_test_step_and_not_the_check \
  a_decision_reads_the_diff_and_the_scripts_from_a_repository; do
  out=$(cargo test -q -p mason-daemon --lib -- --exact "exitcov::tests::$t" 2>&1) || { echo "$out" >&2; fail "$t"; }
  echo "$out" | grep -q '1 passed' || fail "$t did not run"
done
for t in \
  a_check_gets_the_branchs_own_scripts_and_the_ones_that_were_red_not_a_selection \
  the_test_steps_last_red_scripts_are_read_when_it_is_newer_than_the_checks_record; do
  out=$(cargo test -q -p mason-daemon --lib -- --exact "greenreuse::tests::$t" 2>&1) || { echo "$out" >&2; fail "$t"; }
  echo "$out" | grep -q '1 passed' || fail "$t did not run"
done
out=$(cargo test -q -p mason-daemon --test it run_check_own_exits 2>&1) || { echo "$out" >&2; fail "run_check_own_exits"; }
echo "$out" | grep -q '3 passed' || fail "run_check_own_exits did not run"
fi
echo "s1719 OK"
