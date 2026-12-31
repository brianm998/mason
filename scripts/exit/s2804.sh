#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# Stage 2804 exit test: `mason init --yes --workflow solo-fast` in a Swift package writes a
# landing.toml with a `[[tier]]` naming the test step's suite, and the definition accepts it.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib/e2e.sh"
cd "$(git rev-parse --show-toplevel)"
cargo build -q --workspace --bins
bin=$PWD/target/debug/mason
root=$(mktemp -d /tmp/mason-s2804.XXXXXX)
e2e_env "$root"
trap 'rm -rf "$root"' EXIT
pkg=$root/pkg
mkdir -p "$pkg/Sources/P" "$pkg/Tests/PTests"
cat > "$pkg/Package.swift" <<'P'
// swift-tools-version:5.9
import PackageDescription
let package = Package(name: "P", targets: [.target(name: "P"), .testTarget(name: "PTests", dependencies: ["P"])])
P
echo 'public func f() {}' > "$pkg/Sources/P/P.swift"
printf 'import XCTest\n@testable import P\nfinal class PTests: XCTestCase {\n  func testOne() { f() }\n}\n' > "$pkg/Tests/PTests/PTests.swift"
cd "$pkg"
# Accepting the proposed suites runs them once, which needs a Swift toolchain.
command -v swift >/dev/null 2>&1 || { echo "s2804 skipped: no swift toolchain on this machine"; exit 0; }
printf '#!/bin/sh\nexit 0\n' > "$root/claude"
chmod +x "$root/claude"
g() { git -c user.name=t -c user.email=t@t "$@"; }
git init -q -b main
g add -A
g commit -qm init
"$bin" --data-dir "$root/d" --config-dir "$root/c" init --yes --workflow solo-fast --suites accept --agent-bin "$root/claude" >"$root/out" 2>&1 || { cat "$root/out" >&2; exit 1; }
if git cat-file -e mason/setup:.mason/landing.toml 2>/dev/null; then
  git show mason/setup:.mason/landing.toml > "$root/landing.toml"
  git show mason/setup:.mason/mason.toml > "$root/mason.toml"
else
  cp .mason/landing.toml "$root/landing.toml"
  cp .mason/mason.toml "$root/mason.toml"
fi
grep -q '^\[\[tier\]\]' "$root/landing.toml" || { cat "$root/landing.toml" >&2; echo "no tier" >&2; exit 1; }
suite=$(sed -n 's/^\[suite\.\(.*\)\]$/\1/p' "$root/mason.toml" | head -1)
[ -n "$suite" ] || { echo "no suite in mason.toml" >&2; exit 1; }
grep -q "suites = \[.*\"$suite\"" "$root/landing.toml" || { echo "tier does not name suite $suite" >&2; exit 1; }
echo "s2804 ok: tier names $suite"
