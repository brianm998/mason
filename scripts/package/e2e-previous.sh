#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Fetch the newest published release's tarball for TARGET, with its SHA256SUMS and signature, into
# DIR (for e2e-installed.sh, task 3698). Leaves DIR empty, and says so, when there is no earlier
# release or it has no tarball for TARGET; any other failure fails. Needs gh and GH_TOKEN (the
# job's read-only token, not a secret) and GITHUB_REPOSITORY.
#   e2e-previous.sh TARGET DIR
set -euo pipefail
[ $# -eq 2 ] || { echo "usage: e2e-previous.sh TARGET DIR" >&2; exit 2; }
target=$1; dir=$2
repo=${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is not set}
mkdir -p "$dir"
if ! out=$(gh api "repos/$repo/releases/latest" --jq '.tag_name, .assets[].name' 2>&1); then
  case "$out" in
    *"HTTP 404"*) echo "e2e-previous: $repo has no published release"; exit 0 ;;
    *) echo "$out" >&2; exit 1 ;;
  esac
fi
tag=$(printf '%s\n' "$out" | sed -n 1p)
if ! printf '%s\n' "$out" | grep -q "^mason-.*-$target\.tar\.gz$"; then
  echo "::warning::release $tag has no tarball for $target: there is no earlier release to update from"
  exit 0
fi
gh release download "$tag" -R "$repo" -D "$dir" \
  -p "mason-*-$target.tar.gz" -p SHA256SUMS -p SHA256SUMS.minisig
echo "e2e-previous: fetched $tag"
