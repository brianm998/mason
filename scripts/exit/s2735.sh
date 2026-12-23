#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2735 exit test: the iOS pasteboard test does the real write under a timeout and never reads
# UIPasteboard.general.string (the read-back hung the unattended CI simulator).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
f=clients/swift/ios/MasonIOSTests/IOSOnlyTests.swift
grep -q 'func testPasteboardCopierWritesTheSystemPasteboard' "$f"
grep -q 'CommandPasteboard.copy(' "$f"
grep -q 'changeCount' "$f"
grep -q 'hasStrings' "$f"
recipe=$(sed -n '/^ios-test:/,/^$/p' clients/swift/Makefile)
grep -q -- '-test-timeouts-enabled YES' <<<"$recipe"
grep -q -- '-default-test-execution-time-allowance 180 ' <<<"$recipe"
if grep -q 'general\.string' "$f"; then echo "test reads general.string" >&2; exit 1; fi
if grep -q 'XCTSkip' "$f"; then echo "test is skipped" >&2; exit 1; fi
echo "s2735 ok"
