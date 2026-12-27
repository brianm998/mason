#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Put minisign, from its own release and checked by digest, into DIR (release CI, task 3698:
# Homebrew has no minisign bottle for macos-15-intel). The same download as macos-tarball-e2e.
#   macos-minisign.sh DIR
set -euo pipefail
[ $# -eq 1 ] || { echo "usage: macos-minisign.sh DIR" >&2; exit 2; }
dir=$1
work=$(mktemp -d "${TMPDIR:-/tmp}/mason-minisign.XXXXXX")
trap 'rm -rf "$work"' EXIT
curl -fsSL --retry 3 -o "$work/minisign.zip" \
  https://github.com/jedisct1/minisign/releases/download/2.0.1/minisign-2.0.1-macos.zip
echo "ee31659a00637be255009ebfe056a3cd99d7fce08bc4e48dfdabf7e89c95aea6  $work/minisign.zip" \
  | shasum -a 256 -c -
unzip -q -o "$work/minisign.zip" -d "$work/zip"
mkdir -p "$dir"
while IFS= read -r f; do
  if "$f" -v >/dev/null 2>&1; then cp "$f" "$dir/minisign"; break; fi
done < <(find "$work/zip" -type f -name minisign)
test -x "$dir/minisign" || { echo "::error::no minisign in the zip runs here" >&2; exit 1; }
