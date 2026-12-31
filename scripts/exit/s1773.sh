#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1773 exit test (decision 1763): the exit coverage map keeps what earlier rebuilds measured.
#  1. Over a real repository, an old map (in the format before per-entry commits) and the result
#     of one shard that reached a single script, `masond exitcov-merge` keeps the old entry whose
#     script text is unchanged, drops the one whose text changed and the one for a deleted
#     script, and takes the new one.
#  2. The kept entry stays at the commit it was measured at (a code change since may have altered
#     it), and holds the map's own commit back; one a change cannot reach moves to the tip.
#  3. A second merge with the shard that measures what was left fills the map; nothing is owed.
#  4. A script the shard could not measure is listed by `masond exitcov-status`.
#  5. The same rules hold as the daemon's unit and integration tests.
# Outcomes only, no timing assertions: the clock is `--now`.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
root=$PWD
cargo build -q --features mason-daemon/test-config -p mason-daemon --bin masond
masond=$PWD/target/debug/masond
tmp=$(mktemp -d /tmp/mason-s1773.XXXXXX)
e2e_env "$tmp"
trap 'rm -rf "$tmp" "$tmp.files"' EXIT
fail() { echo "s1773 FAIL: $*" >&2; exit 1; }
mkdir -p "$tmp.files"
cd "$tmp"
g() { git -c user.name=t -c user.email=t@t -c commit.gpgsign=false "$@"; }
g init -q -b main .
mkdir -p scripts/exit crates/x/src
printf 'fn foo() {\n    1;\n}\n\nfn bar() {\n    2;\n}\n' > crates/x/src/a.rs
for i in 1 2 3 4; do printf '#!/usr/bin/env bash\n# header\necho %s\n' "$i" > "scripts/exit/s$i.sh"; done
g add -A; g commit -qm base
base=$(g rev-parse HEAD)
fnv() { python3 -I -c '
import sys
h = 0xcbf29ce484222325
for b in sys.stdin.read().rstrip().encode():
    h = ((h ^ b) * 0x100000001b3) & 0xffffffffffffffff
print(h)'; }
scripthash() { grep -v '^# ' "$1" | grep -v '^$' | sed 's/[[:space:]]*$//' | fnv; }
now=1000000
# The old map, in the older format (no commit, time or seconds per script): s1 ran foo, s2 ran bar,
# s4 ran nothing. s3 was never measured.
{
  echo "commit=$base"; echo "made_at=$((now - 100))"; echo "traced=1"
  for i in 1 2 4; do echo "script scripts/exit/s$i.sh $(scripthash scripts/exit/s$i.sh)"; done
  echo "fns scripts/exit/s1.sh crates/x/src/a.rs::foo"
  echo "files scripts/exit/s1.sh crates/x/src/a.rs"
  echo "fns scripts/exit/s2.sh crates/x/src/a.rs::bar"
  echo "files scripts/exit/s2.sh crates/x/src/a.rs"
} > "$tmp.files/old.kv"

echo "== a change: foo's body, s2's text, s4 deleted"
sed -i.bak 's/^    1;/    9;/' crates/x/src/a.rs; rm -f crates/x/src/a.rs.bak
printf '#!/usr/bin/env bash\necho changed\n' > scripts/exit/s2.sh
g rm -q scripts/exit/s4.sh
g add -A; g commit -qm change
tip=$(g rev-parse HEAD)

echo "== a shard that reached s3 only"
{
  echo "commit=$tip"; echo "made_at=$now"; echo "traced=1"
  echo "script scripts/exit/s3.sh $(scripthash scripts/exit/s3.sh) $tip $now 12"
  echo "fns scripts/exit/s3.sh crates/x/src/a.rs::foo"
} > "$tmp.files/shard1.kv"
"$masond" exitcov-merge --old "$tmp.files/old.kv" --tip "$tip" --now "$now" --out "$tmp.files/m1.kv" "$tmp.files/shard1.kv" 2> "$tmp.files/err1.txt"
grep -q 'scripts/exit/s1.sh=code it ran changed' "$tmp.files/err1.txt" || fail "s1 not owed: $(cat "$tmp.files/err1.txt")"
grep -q 'scripts/exit/s2.sh=text changed' "$tmp.files/err1.txt" || fail "s2 not owed as edited"
grep -q 'scripts/exit/s3.sh=not in the map' "$tmp.files/err1.txt" || fail "s3 not owed as unmapped"
! grep -q 's4' "$tmp.files/err1.txt" || fail "the deleted s4 is owed"
scripts=$(grep '^script ' "$tmp.files/m1.kv" | cut -d' ' -f2 | tr '\n' ' ')
[ "$scripts" = "scripts/exit/s1.sh scripts/exit/s3.sh " ] || fail "the map holds: $scripts"
# s1 stays where it was measured (the map's own commit, with no per-entry commit, was the base); s3 is at the tip.
grep -q "^script scripts/exit/s1.sh [0-9]* $base $((now - 100)) 0$" "$tmp.files/m1.kv" || fail "s1: $(grep '^script scripts/exit/s1.sh' "$tmp.files/m1.kv")"
grep -q "^script scripts/exit/s3.sh [0-9]* $tip $now 12$" "$tmp.files/m1.kv" || fail "s3: $(grep '^script scripts/exit/s3.sh' "$tmp.files/m1.kv")"
grep -q "^commit=$base$" "$tmp.files/m1.kv" || fail "the map's commit is not held back: $(head -1 "$tmp.files/m1.kv")"
echo "   kept s1 at its commit, dropped s2 and s4, took s3"

echo "== a second rebuild measures what is left; s4's replacement, a slow script, is listed"
printf '#!/usr/bin/env bash\necho slow\n' > scripts/exit/s5.sh
g add -A; g commit -qm slow
tip2=$(g rev-parse HEAD)
{
  echo "commit=$tip2"; echo "made_at=$((now + 3600))"; echo "traced=1"
  echo "script scripts/exit/s1.sh $(scripthash scripts/exit/s1.sh) $tip2 $((now + 3600)) 9"
  echo "script scripts/exit/s2.sh $(scripthash scripts/exit/s2.sh) $tip2 $((now + 3600)) 9"
  echo "skipped scripts/exit/s5.sh $(scripthash scripts/exit/s5.sh) $((now + 3600)) 900 over 900 s"
} > "$tmp.files/shard2.kv"
"$masond" exitcov-merge --old "$tmp.files/m1.kv" --tip "$tip2" --now "$((now + 3600))" --out "$tmp.files/m2.kv" "$tmp.files/shard2.kv" 2> "$tmp.files/err2.txt"
grep -q 'scripts/exit/s1.sh=code it ran changed' "$tmp.files/err2.txt" || fail "s1 still owed? $(cat "$tmp.files/err2.txt")"
grep -q 'scripts/exit/s5.sh=not in the map' "$tmp.files/err2.txt" || fail "s5 is new"
scripts=$(grep '^script ' "$tmp.files/m2.kv" | cut -d' ' -f2 | tr '\n' ' ')
[ "$scripts" = "scripts/exit/s1.sh scripts/exit/s2.sh scripts/exit/s3.sh " ] || fail "the map now holds: $scripts"
grep -q "^commit=$tip2$" "$tmp.files/m2.kv" || fail "the map's commit did not move to the tip: $(head -1 "$tmp.files/m2.kv")"
grep -q '^skipped scripts/exit/s5.sh [0-9]* [0-9]* 900 over 900 s$' "$tmp.files/m2.kv" || fail "s5 not listed as skipped"
"$masond" exitcov-status --map "$tmp.files/m2.kv" | grep -qF 'scripts/exit/s5.sh: over 900 s (900 s)' || fail "status does not list s5"

echo "== a third rebuild, nothing changed: nothing is owed, and s5 is held back"
"$masond" exitcov-merge --old "$tmp.files/m2.kv" --tip "$tip2" --now "$((now + 7200))" --out "$tmp.files/m3.kv" 2> "$tmp.files/err3.txt"
grep -q 'todo before: $' "$tmp.files/err3.txt" || fail "something is still owed: $(cat "$tmp.files/err3.txt")"

echo "== the daemon's own tests of the same rules"
cd "$root"
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -p mason-daemon --lib exitcov -- --quiet
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -p mason-daemon --test it exitcov_carry:: -- --quiet
echo "s1773 OK"
