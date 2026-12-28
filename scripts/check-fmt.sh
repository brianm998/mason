#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# rustfmt over every tracked .rs file of the repository it is run in, with the workspace edition.
# `cargo fmt` follows `mod` lines only, so it never reaches the files of a generated module list
# (decision 3691). Run it beside `cargo fmt`, not instead of it.
# Usage: check-fmt.sh [--fix]   (--fix formats the files instead of checking them)
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
mode=--check
case "${1:-}" in
  "") ;;
  --fix) mode= ;;
  *) echo "usage: check-fmt.sh [--fix]" >&2; exit 2 ;;
esac
edition=$(sed -n 's/^edition *= *"\([0-9]*\)".*/\1/p' Cargo.toml | head -n 1)
[ -n "$edition" ] || { echo "check-fmt: no edition in Cargo.toml" >&2; exit 2; }
files=()
while IFS= read -r -d '' f; do
  # A generated file, or a fixture that is unformatted on purpose, is left out here by its own
  # `case` line with the reason. There is none today.
  if [ -f "$f" ]; then files+=("$f"); fi
done < <(git ls-files -z -- '*.rs')
[ "${#files[@]}" -gt 0 ] || exit 0
# Every file is named in one call, so the unstable `skip_children` option is not needed.
rustfmt --edition "$edition" --color never $mode "${files[@]}"
