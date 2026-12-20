#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the helper binaries the daemon's and the adapters' tests start (`masond`, `mason`,
# `step-host`, `mason-mcp`, `fake-*`) once, in the suite's build step (#2891), so a test finds them
# at target/<profile>/<name> instead of running a nested `cargo build`. Arguments are the package
# and target flags of the suite's test command (`--workspace`, or `-p a -p b --test t`): the
# helpers are built only when they select `--workspace`, `mason-daemon` or `mason-adapters`, since
# no other package's tests call `bin()`. The target directory is the suite's (lib-target-dir.sh),
# so cargo reuses the dependency build the `--no-run` just made.
# The repository is the working directory's, not the script's: a gate script runs from a read-only
# copy of the base commit (MASON_GATES, #2380).
cd "$(git rev-parse --show-toplevel)" || exit 1
# shellcheck source=scripts/lib-target-dir.sh
. "${MASON_GATES:-.}/scripts/lib-target-dir.sh"
need=0
prev=""
for a in "$@"; do
    case "$a" in
    --workspace) need=1 ;;
    -p=* | --package=*)
        case "${a#*=}" in mason-daemon | mason-adapters) need=1 ;; esac
        ;;
    esac
    case "$prev" in
    -p | --package)
        case "$a" in mason-daemon | mason-adapters) need=1 ;; esac
        ;;
    esac
    prev="$a"
done
[ "$need" = 1 ] || exit 0
# The list is scripts/lib/test-helpers.txt (shared with test-shard.py). A helper with features, as
# `masond`'s `test-config`, is its own invocation, as `bin_build_args` builds it; the rest build
# together, without the feature, as the nested build did.
list="${MASON_GATES:-.}/scripts/lib/test-helpers.txt"
plain=""
while read -r pkg bin feat; do
    case "$pkg" in "" | "#"*) continue ;; esac
    if [ "$feat" = "-" ] || [ -z "$feat" ]; then
        plain="$plain -p $pkg --bin $bin"
    else
        cargo build -q -p "$pkg" --bin "$bin" --features "$feat" || exit 1
    fi
done <"$list"
# shellcheck disable=SC2086
exec cargo build -q $plain
