#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2875 exit test: a sharded run follows the narrowing (audit item R1). Names after the cargo
# test's `--` run once across the shards, not on every one, and a name that matches nothing is
# reported. Counted from output lines, never timed.
set -euo pipefail
cd "$(dirname "$0")/../.."
root=$PWD

echo "== split_libtest unit tests"
python3 -I scripts/tests/test_shard_names.py

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fx="$tmp/fx"
mkdir -p "$fx/src" "$fx/tests" "$fx/.mason"
cat > "$fx/Cargo.toml" <<'T'
[package]
name = "scratch"
version = "0.1.0"
edition = "2021"
[[test]]
name = "plain"
path = "tests/plain.rs"
harness = false
T
{
    echo '#[cfg(test)] mod mod_a {'
    for i in 1 2 3 4 5 6; do echo "  #[test] fn t$i() {}"; done
    echo '  #[test] fn prefix_only_extra() {}'
    echo '}'
    echo '#[cfg(test)] mod mod_b {'
    for i in 1 2 3 4 5; do echo "  #[test] fn u$i() {}"; done
    echo '}'
} > "$fx/src/lib.rs"
echo 'fn main() { println!("plain ran"); }' > "$fx/tests/plain.rs"
echo '{"shards": 3, "shard_lists": []}' > "$fx/.mason/run.json"
export CARGO_TARGET_DIR="$tmp/target"

run_shards() { # outputs of shards 1..3 into $tmp/out.K, for the cargo test words given
    for k in 1 2 3; do
        (cd "$fx" && python3 -I "$root/scripts/test-shard.py" --shard "$k" -- "$@" > "$tmp/out.$k" 2>&1) \
            || { cat "$tmp/out.$k" >&2; echo "FAILED: shard $k exited non-zero" >&2; exit 1; }
    done
}
ran() { cat "$tmp"/out.[123] | sed -n 's/^test \(.*\) \.\.\. ok.*$/\1/p' | sort; }
check() { # description, wanted (sorted, newline separated)
    local got; got=$(ran)
    [ "$got" = "$2" ] || { echo "got: $got" >&2; echo "FAILED: $1: wanted [$2]" >&2; exit 1; }
    echo "ok: $1"
}

echo "== substring names: each match runs once, nothing else"
run_shards cargo test --lib -- mod_a::t mod_b::u2 nomatch_zzz
check "substring names ran once" "$(printf '%s\n' mod_a::t1 mod_a::t2 mod_a::t3 mod_a::t4 mod_a::t5 mod_a::t6 mod_b::u2 | sort)"
n=$(grep -h "name matched no test: nomatch_zzz" "$tmp"/out.[123] | wc -l | tr -d ' ')
[ "$n" = 3 ] || { echo "FAILED: unmatched name reported on $n shards, wanted 3" >&2; exit 1; }
echo "ok: an unmatched name is reported on every shard"

echo "== --exact: a prefix runs nothing and is reported"
run_shards cargo test --lib -- --exact mod_a::t1 mod_a::t
check "exact names ran once" "mod_a::t1"
n=$(grep -h "name matched no test: mod_a::t$" "$tmp"/out.[123] | wc -l | tr -d ' ')
[ "$n" = 3 ] || { echo "FAILED: prefix reported on $n shards, wanted 3" >&2; exit 1; }
echo "ok: an exact prefix is reported"

echo "== no names: every test runs on exactly one shard"
run_shards cargo test --lib
check "every test once" "$(printf '%s\n' mod_a::prefix_only_extra mod_a::t1 mod_a::t2 mod_a::t3 mod_a::t4 mod_a::t5 mod_a::t6 mod_b::u1 mod_b::u2 mod_b::u3 mod_b::u4 mod_b::u5 | sort)"

echo "== a binary that cannot list runs whole on one shard when names are given"
run_shards cargo test --test plain -- some_name
n=$(grep -h "^plain ran" "$tmp"/out.[123] | wc -l | tr -d ' ')
[ "$n" = 1 ] || { echo "FAILED: the unlistable binary ran $n times, wanted 1" >&2; exit 1; }
echo "ok: the unlistable binary ran once"
