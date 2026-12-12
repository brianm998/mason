#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s665: a changed file outside a crate's src/ cannot be placed by function, so the binaries it can
# reach run whole with the reason printed (decision 1656 rule 6: no map, or a file the map has no
# record of, runs whole). The earlier rule, selecting only the targets whose text reads the file,
# was decision 0658; 1656 superseded it. The probe sets no coverage map, so every case here is the
# no-map case. The map path is covered by the affected.rs unit tests.
set -euo pipefail
cd "$(dirname "$0")/../.."
repo=$PWD
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
mkdir -p crates/a/src crates/a/tests/support crates/b/src crates/b/tests
printf '[workspace]\nresolver = "2"\nmembers = ["crates/*"]\n' > Cargo.toml
for c in a b; do
  printf '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2021"\n' $c > crates/$c/Cargo.toml
  : > crates/$c/src/lib.rs
done
: > crates/a/tests/support/mod.rs
printf 'mod support;\n#[test]\nfn t() {}\n' > crates/a/tests/uses_support.rs
printf '#[test]\nfn t() {}\n' > crates/a/tests/plain.rs
printf '#[test]\nfn t() { include_str!("../../../data.toml"); }\n' > crates/b/tests/reads_data.rs
printf '#[test]\nfn t() {}\n' > crates/b/tests/other.rs
printf 'x = 1\n' > data.toml
cargo generate-lockfile --offline -q
git init -q . && git add -A

probe() { # paths...
  (cd "$repo" && MASON_NARROW_PROBE_ROOT="$scratch" MASON_NARROW_PROBE_PATHS="$*" \
    cargo test -q -p mason-daemon --lib scope::tests::narrow_probe -- --exact --nocapture 2>&1 \
    | grep '^NARROW:' | head -1)
}
want() { # what, got, must-contain, must-not-contain
  echo "$1 -> $2"
  case $2 in *"$3"*) ;; *) echo "FAIL: $1 lacks $3"; exit 1;; esac
  if [ -n "${4:-}" ]; then case $2 in *"$4"*) echo "FAIL: $1 has $4"; exit 1;; esac; fi
}
r=$(probe crates/a/tests/support/mod.rs)
# A file of crate a that no target owns reaches a's binaries (and its dependents'), run whole.
want support "$r" "-p a" "-p b"
r=$(probe data.toml)
# A file outside every crate reaches every binary of the workspace, run whole.
want data.toml "$r" "-p a"
want data.toml "$r" "-p b"
r=$(probe Cargo.lock)
want Cargo.lock "$r" "runs whole because \`Cargo.lock\` changed"
echo "s665 OK"
