#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2638 exit test (#2651): under `[nodes] coordinator_only`, `mason hook bash` does not read the
# text of a here-document as commands, but still refuses a shell-fed one and a real test after it.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

cargo build -q -p mason-pipeline --bins
mason="${CARGO_TARGET_DIR:-$PWD/target}/debug/mason"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/cfg" "$tmp/wt" "$tmp/home"
printf '[nodes]\ncoordinator_only = true\n' > "$tmp/cfg/daemon.toml"

# ask <command>: the hook's answer.
ask() {
    python3 -c 'import json,sys; print(json.dumps({"tool_name":"Bash","cwd":sys.argv[1],"tool_input":{"command":sys.argv[2]}}))' "$tmp/wt" "$1" |
        env -i PATH="$PATH" HOME="$tmp/home" MASON_CONFIG_DIR="$tmp/cfg" "$mason" hook bash
}
allowed() {
    out=$(ask "$1")
    case "$out" in *'"permissionDecision":"deny"'*) echo "FAILED: refused: $1: $out" >&2; exit 1 ;; esac
}
denied() {
    out=$(ask "$1")
    case "$out" in *'"permissionDecision":"deny"'*) ;; *) echo "FAILED: not refused: $1: $out" >&2; exit 1 ;; esac
}

denied 'cargo test -p mason-daemon'
allowed $'cat > s.sh <<\'EOF\'\ncargo test -p mason-daemon\nEOF'
allowed $'python3 - <<\'EOF\'\nprint("cargo test")\nEOF'
denied $'bash <<\'EOF\'\ncargo test\nEOF'
denied $'cat <<EOF\nx\nEOF\ncargo test'
echo "s2638 ok"
