#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1668 exit test (decision 1658): exit scripts are selected from the measured map.
#  1. Over a real repository and a hand-made map, `masond exitcov-select` picks: the script that
#     executed the changed function (not the one that executed another function of the file), a
#     new script, an edited script, and a script that opened a changed doc; it picks nothing for a
#     comment-only edit of a script; a `mod` line or a new source file picks the scripts that
#     touched that crate (decision 2335).
#  2. A hunk outside the known functions selects every script that ran the file.
#  3. No map: every script, saying so.
#  4. The rules also hold as the daemon's unit tests.
# Outcomes only, no timing assertions.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
cargo build -q --features mason-daemon/test-config -p mason-daemon --bin masond
masond=$PWD/target/debug/masond
tmp=$(mktemp -d /tmp/mason-s1668.XXXXXX)
e2e_env "$tmp"
trap 'rm -rf "$tmp" "$tmp.map.kv"' EXIT
fail() { echo "s1668 FAIL: $*" >&2; exit 1; }
cd "$tmp"
g() { git -c user.name=t -c user.email=t@t -c commit.gpgsign=false "$@"; }
g init -q -b main .
mkdir -p scripts/exit crates/x/src docs
printf 'fn foo() {\n    1;\n}\n\nfn bar() {\n    2;\n}\n\nconst K: u32 = 1;\n' > crates/x/src/a.rs
printf 'pub fn lib() {}\n' > crates/x/src/lib.rs
for i in 1 2 3; do printf '#!/usr/bin/env bash\n# header\necho %s\n' "$i" > "scripts/exit/s$i.sh"; done
echo doc > docs/a.md
g add -A; g commit -qm base
base=$(g rev-parse HEAD)
# The map is made by hand in the unit-tested format: s1 ran foo and read docs/a.md, s2 ran bar, s3
# ran neither. Each script's hash is of its text without comments.
# FNV-1a of the text without comments and blank lines, as exitcov::script_hash computes it.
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
  echo "reads scripts/exit/s1.sh docs/a.md"
  echo "script scripts/exit/s2.sh $(scripthash 2)"
  echo "fns scripts/exit/s2.sh crates/x/src/a.rs::bar"
  echo "files scripts/exit/s2.sh crates/x/src/a.rs"
  echo "script scripts/exit/s3.sh $(scripthash 3)"
} > "$tmp.map.kv"
sel() { "$masond" exitcov-select --map "$tmp.map.kv" "$base" HEAD | grep -E '^scripts/' | tr '\n' ' ' | sed 's/ $//'; }

echo "== a changed function selects the scripts that executed it"
sed -i.bak 's/^    1;/    9;/' crates/x/src/a.rs; rm -f crates/x/src/a.rs.bak
g commit -qam foo
[ "$(sel)" = "scripts/exit/s1.sh" ] || fail "foo edit selected: $(sel)"

echo "== a hunk outside the known functions selects every script that ran the file"
g reset -q --hard "$base"
sed -i.bak 's/^const K: u32 = 1;/const K: u32 = 2;/' crates/x/src/a.rs; rm -f crates/x/src/a.rs.bak
g commit -qam const
[ "$(sel)" = "scripts/exit/s1.sh scripts/exit/s2.sh" ] || fail "const edit selected: $(sel)"

echo "== a mod line or a new source file selects the scripts that touched that crate"
g reset -q --hard "$base"
printf 'mod newmod;\npub fn lib() {}\n' > crates/x/src/lib.rs
g commit -qam modline
[ "$(sel)" = "scripts/exit/s1.sh scripts/exit/s2.sh" ] || fail "mod line selected: $(sel)"
g reset -q --hard "$base"
printf 'pub fn n() {}\n' > crates/x/src/newmod.rs
g add -A; g commit -qm newfile
[ "$(sel)" = "scripts/exit/s1.sh scripts/exit/s2.sh" ] || fail "new source file selected: $(sel)"

echo "== a comment-only script edit selects nothing"
g reset -q --hard "$base"
printf '#!/usr/bin/env bash\n# a new header\n# another\necho 3\n' > scripts/exit/s3.sh
g commit -qam quiet
[ -z "$(sel)" ] || fail "comment-only script edit selected: $(sel)"

echo "== a changed doc selects the script that opened it; a new and an edited script run"
g reset -q --hard "$base"
echo more >> docs/a.md
printf '#!/usr/bin/env bash\necho new\n' > scripts/exit/s4.sh
printf '#!/usr/bin/env bash\necho changed\n' > scripts/exit/s2.sh
g add -A; g commit -qm several
[ "$(sel)" = "scripts/exit/s2.sh scripts/exit/s4.sh scripts/exit/s1.sh" ] || fail "several edits selected: $(sel)"

echo "== no map: every script, saying so"
out=$("$masond" exitcov-select --map "$tmp.none.kv" "$base" HEAD)
echo "$out" | head -1 | grep -q 'no coverage map yet; running all' || fail "no-map summary: $out"
echo "$out" | grep -qx 'all' || fail "no-map selection is not all: $out"

cd - >/dev/null
for t in \
  a_changed_function_selects_the_scripts_that_executed_it \
  a_hunk_outside_the_known_functions_selects_every_script_that_ran_the_file \
  comment_and_blank_hunks_select_nothing \
  a_use_or_mod_hunk_picks_the_scripts_that_touched_the_crate \
  new_and_edited_scripts_run_and_a_comment_only_edit_does_not \
  a_script_whose_text_differs_from_the_maps_runs \
  a_decision_reads_the_diff_and_the_scripts_from_a_repository; do
  out=$(cargo test -q -p mason-daemon --lib -- --exact "exitcov::tests::$t" 2>&1) || { echo "$out" >&2; fail "$t"; }
  echo "$out" | grep -q '1 passed' || fail "$t did not run"
done
echo "s1668 OK"
